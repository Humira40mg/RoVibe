//! "Memory" page (plan §6.6): what is written about the games. One card per game, then the game's map
//! (its notes as points tied by their links, note_graph.rs): click a point to read the note beside it.
//! The same notes as a list, with search and filters; open one in Obsidian or in an editor; map a
//! game's script modules (`rovibe memory scan`, run in the background).
//!
//! The vault is plain Markdown that the user may edit in Obsidian at any time: the page re-reads it
//! (only changed files) when it is shown, when the window gets the focus, and when a file monitor on
//! the vault's folders fires.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::config::Environment;
use rovibe_core::games;
use rovibe_core::memory::{self, KINDS, Note, NoteRef, Query};
use rovibe_core::noteicons::{self, Icons};
use rovibe_core::notemap::{self, TEAM_KINDS};

use crate::dialogs::Shared;
use crate::note_graph::NoteGraph;
use crate::studio_page::run_rovibe;

/// Points on a map, at most.
const MAP_POINTS: usize = 400;
/// A game with more script modules than this opens without them: its systems and decisions first.
const MANY_MODULES: usize = 60;

/// The body without RoVibe's block markers (HTML comments Obsidian hides too).
fn display_body(body: &str) -> String {
    body.lines()
        .filter(|l| !l.trim_start().starts_with("<!-- rovibe:"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn esc(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}

/// Inline Markdown: `code`, **bold**, [[target|label]] links.
fn inline_md(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if let Some(r) = rest.strip_prefix('`') {
            if let Some(j) = r.find('`') {
                out.push_str(&format!("<tt>{}</tt>", esc(&r[..j])));
                rest = &r[j + 1..];
                continue;
            }
        }
        if let Some(r) = rest.strip_prefix("**") {
            if let Some(j) = r.find("**") {
                out.push_str(&format!("<b>{}</b>", inline_md(&r[..j])));
                rest = &r[j + 2..];
                continue;
            }
        }
        if let Some(r) = rest.strip_prefix("[[") {
            if let Some(j) = r.find("]]") {
                let inner = &r[..j];
                let (target, label) = match inner.split_once('|') {
                    Some((t, l)) => (t, l),
                    None => (inner, inner.rsplit('/').next().unwrap_or(inner)),
                };
                let target = target.split('#').next().unwrap_or(target).trim();
                out.push_str(&tr!(
                    "<a href=\"note:{v1}\">{v2}</a>",
                    v1 = esc(target),
                    v2 = esc(label.trim())
                ));
                rest = &r[j + 2..];
                continue;
            }
        }
        out.push_str(&esc(&c.to_string()));
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A Markdown subset to Pango markup: headings, lists, code blocks, inline code, bold, wikilinks.
pub(crate) fn md_to_pango(md: &str) -> String {
    let mut lines = vec![];
    let mut code = false;
    for l in md.lines() {
        let t = l.trim_start();
        if t.starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            lines.push(format!("<tt>{}</tt>", esc(l)));
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && t[level..].starts_with(' ') {
            let size = match level {
                1 => "x-large",
                2 => "large",
                _ => "medium",
            };
            lines.push(format!(
                "<span weight=\"bold\" size=\"{size}\">{}</span>",
                inline_md(t[level..].trim())
            ));
        } else if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            let indent = "  ".repeat((l.len() - t.len()) / 2 + 1);
            lines.push(format!("{indent}• {}", inline_md(item)));
        } else {
            lines.push(inline_md(l));
        }
    }
    lines.join("\n")
}

/// Kinds of notes in the order the legend shows them; the team's kinds share one entry.
const LEGEND: [&str; 7] = [
    "system",
    "asset-set",
    "decision",
    "lesson",
    "update",
    "note",
    "module",
];

/// What a kind of note is called: one note, and several.
fn kind_name(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "system" => (tr!("System"), tr!("Systems")),
        "module" => (tr!("Script"), tr!("Scripts")),
        "asset-set" => (tr!("Asset set"), tr!("Asset sets")),
        "decision" => (tr!("Decision"), tr!("Decisions")),
        "lesson" => (tr!("Lesson"), tr!("Lessons")),
        "update" => (tr!("Update"), tr!("Updates")),
        "index" => (tr!("Index"), tr!("Indexes")),
        "profile" => (tr!("Profile"), tr!("Team")),
        "playbook" => (tr!("Playbook"), tr!("Team")),
        "report" => (tr!("Report"), tr!("Team")),
        "mission" => (tr!("Mission"), tr!("Team")),
        "relay" => (tr!("Handover"), tr!("Team")),
        "preference" => (tr!("Preference"), tr!("Team")),
        _ => (tr!("Note"), tr!("Notes")),
    }
}

/// A kind as [`KINDS`] knows it (notes written elsewhere may say anything).
fn known_kind(kind: Option<&str>) -> &'static str {
    KINDS
        .iter()
        .copied()
        .find(|k| Some(*k) == kind)
        .unwrap_or("note")
}

/// `[[wikilinks]]` as Markdown links to `note:<target>`, code left alone.
fn link_notes(md: &str) -> String {
    let mut out = String::new();
    let mut fence = false;
    for line in md.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
        }
        if fence {
            out.push_str(line);
            continue;
        }
        let mut code = false;
        let mut rest = line;
        while let Some(c) = rest.chars().next() {
            code ^= c == '`';
            if let (false, Some(r)) = (code, rest.strip_prefix("[[")) {
                if let Some(j) = r.find("]]") {
                    let inner = &r[..j];
                    let (target, label) = match inner.split_once('|') {
                        Some((t, l)) => (t, l),
                        None => (inner, inner.rsplit('/').next().unwrap_or(inner)),
                    };
                    let target = target.split('#').next().unwrap_or(target).trim();
                    let target = target.replace(['<', '>', '\\'], "");
                    let label = label.trim().replace(['[', ']', '\\'], "");
                    // An embedded note (`![[…]]`) is a link too: there is no picture to show.
                    if out.ends_with('!') {
                        out.pop();
                    }
                    out.push_str(&format!("[{label}](<note:{target}>)"));
                    rest = &r[j + 2..];
                    continue;
                }
            }
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The title a person would give a note: missions and reports are files called `MISSION` or by their
/// date, an employee's own files are named after what they are.
fn shown_title(env: &Environment, n: &NoteRef) -> String {
    let kind = known_kind(n.kind.as_deref());
    let folder = n.path.rsplit_once('/').map_or("", |(d, _)| d);
    let employee = n
        .path
        .strip_prefix(&format!("{}/", rovibe_core::team::TEAM))
        .and_then(|p| p.split('/').next());
    match kind {
        "mission" | "report" => memory::front_title(env, &n.path)
            .unwrap_or_else(|| folder.rsplit('/').next().unwrap_or(&n.title).to_string()),
        "relay" => memory::front_title(env, &format!("{folder}/MISSION"))
            .unwrap_or_else(|| n.title.clone()),
        "profile" | "playbook" => match employee {
            Some(e) => format!("{} · {e}", kind_name(kind).0),
            None => n.title.clone(),
        },
        _ => n.title.clone(),
    }
}

/// An emoji on the colour of its kind.
fn badge(emoji: &str, kind: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(emoji));
    l.add_css_class("rv-badge");
    l.add_css_class(class);
    l.add_css_class(&format!("rv-kind-{kind}"));
    l.set_valign(gtk::Align::Start);
    l.set_halign(gtk::Align::Center);
    l
}

fn text(s: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(s));
    l.set_xalign(0.0);
    l.add_css_class(class);
    l
}

/// What the left side shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    /// One card per game.
    Games,
    Map,
    List,
    /// Nothing written yet.
    Empty,
}

type OnGame = Rc<dyn Fn(&str)>;

pub struct MemoryPage {
    pub root: gtk::Widget,
    ctx: Shared,
    window: RefCell<Option<gtk::Window>>,
    toast: Rc<dyn Fn(&str)>,
    search: gtk::SearchEntry,
    kind: gtk::DropDown,
    game: gtk::DropDown,
    game_model: gtk::StringList,
    /// Slugs behind the game drop-down (index 0 is "All games").
    game_slugs: RefCell<Vec<String>>,
    count: gtk::Label,
    as_map: gtk::ToggleButton,
    views: gtk::Stack,
    view: Cell<View>,
    paned: gtk::Paned,
    games: gtk::FlowBox,
    graph: Rc<NoteGraph>,
    legend: gtk::FlowBox,
    /// What is going on with the map (emojis being picked, notes left out).
    status: gtk::Label,
    /// Kinds the map leaves out.
    hidden: RefCell<BTreeSet<String>>,
    /// Notes the map has no room for.
    left_out: Cell<usize>,
    /// The game on the map.
    mapped: RefCell<Option<String>>,
    list: gtk::ListBox,
    /// Note paths behind the list rows.
    rows: RefCell<Vec<String>>,
    reader: gtk::ScrolledWindow,
    detail: gtk::Box,
    current: RefCell<Option<String>>,
    icons: RefCell<Icons>,
    /// The small model is picking emojis; it could not (not asked again before the next start).
    picking: Cell<bool>,
    pick_failed: RefCell<Option<String>>,
    stale: Cell<bool>,
    reload_pending: Cell<bool>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    watched: RefCell<Option<std::path::PathBuf>>,
    filling_games: Cell<bool>,
    /// The sidebar's game, as last heard.
    asked: RefCell<Option<String>>,
    on_game: RefCell<Option<OnGame>>,
    /// The note in the reader and the emojis it shows: the same ones are not drawn again (the page
    /// re-reads the vault each time the window gets the focus).
    drawn: RefCell<Option<(Note, Vec<String>)>>,
    /// Environment of the last reload.
    env_name: RefCell<Option<String>>,
}

impl MemoryPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<MemoryPage> {
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(tr!("Search systems, modules, decisions, lessons…")));
        search.set_hexpand(true);
        let mut kinds = vec![tr!("All kinds")];
        kinds.extend(
            KINDS
                .iter()
                .filter(|k| **k != "index")
                .map(|k| kind_name(k).0),
        );
        let kind = gtk::DropDown::from_strings(&kinds);
        let game_model = gtk::StringList::new(&[tr!("All games")]);
        let game = gtk::DropDown::builder().model(&game_model).build();
        let count = gtk::Label::new(None);
        count.add_css_class("rv-mem-count");
        let as_map = gtk::ToggleButton::with_label(tr!("Map"));
        as_map.set_tooltip_text(Some(tr!("The game's notes as points tied by their links")));
        let as_list = gtk::ToggleButton::with_label(tr!("List"));
        as_list.set_group(Some(&as_map));
        as_map.set_active(true);
        let switch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switch.add_css_class("rv-seg");
        switch.set_valign(gtk::Align::Center);
        switch.append(&as_map);
        switch.append(&as_list);
        let scan = gtk::Button::with_label(tr!("Map the code"));
        scan.set_tooltip_text(Some(
            tr!("Write one note per script module of the chosen game (or every game), with its require/import links"),
        ));
        let vault = gtk::Button::with_label(tr!("Open the vault folder"));
        vault.set_tooltip_text(Some(tr!(
            "Open the vault folder (open it in Obsidian as a vault)"
        )));
        let more_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let more_pop = gtk::Popover::builder().child(&more_box).build();
        for b in [&scan, &vault] {
            more_box.append(b);
            let pop = more_pop.downgrade();
            b.connect_clicked(move |_| {
                if let Some(p) = pop.upgrade() {
                    p.popdown();
                }
            });
        }
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .popover(&more_pop)
            .valign(gtk::Align::Center)
            .tooltip_text(tr!("Map the code, open the vault folder"))
            .build();
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("rv-mem-bar");
        let every_game = gtk::Button::from_icon_name("view-grid-symbolic");
        every_game.set_tooltip_text(Some(tr!("All games")));
        every_game.set_valign(gtk::Align::Center);
        for w in [
            every_game.upcast_ref::<gtk::Widget>(),
            switch.upcast_ref(),
            search.upcast_ref(),
            game.upcast_ref(),
            more.upcast_ref(),
        ] {
            bar.append(w);
        }

        let games = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .column_spacing(16)
            .row_spacing(16)
            .valign(gtk::Align::Start)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        let games_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&games)
            .build();

        let graph = NoteGraph::new();
        let legend = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(12)
            .column_spacing(6)
            .row_spacing(6)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Start)
            .build();
        legend.add_css_class("rv-legend");
        let status = gtk::Label::new(None);
        status.add_css_class("rv-map-status");
        status.set_halign(gtk::Align::Start);
        status.set_valign(gtk::Align::End);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        status.set_visible(false);
        let zoom = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        zoom.add_css_class("rv-map-zoom");
        zoom.set_halign(gtk::Align::End);
        zoom.set_valign(gtk::Align::End);
        for (label, tip, by) in [
            ("−", tr!("Zoom out"), Some(1.0 / 1.3)),
            ("+", tr!("Zoom in"), Some(1.3)),
            ("⤢", tr!("See the whole map"), None),
        ] {
            let b = gtk::Button::with_label(label);
            b.set_tooltip_text(Some(tip));
            b.update_property(&[gtk::accessible::Property::Label(tip)]);
            let g = graph.clone();
            b.connect_clicked(move |_| match by {
                Some(by) => g.zoom(by, None),
                None => g.fit(),
            });
            zoom.append(&b);
        }
        let map = gtk::Overlay::new();
        map.set_child(Some(&graph.area));
        map.add_overlay(&legend);
        map.add_overlay(&status);
        map.add_overlay(&zoom);

        let list = gtk::ListBox::new();
        list.add_css_class("rv-notes");
        let list_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .build();

        let list_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        list_bar.add_css_class("rv-notes-bar");
        count.set_hexpand(true);
        count.set_xalign(0.0);
        list_bar.append(&count);
        list_bar.append(&kind);
        list_scroll.set_vexpand(true);
        let list_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list_page.append(&list_bar);
        list_page.append(&list_scroll);

        let empty = adw::StatusPage::builder()
            .icon_name("x-office-document-symbolic")
            .title(tr!("Game memory"))
            .description(
                tr!("Markdown notes on each game's systems, script modules, decisions and lessons, written by \
                 you and by agents. Agents search it before building something and get a short briefing \
                 when they start.\n\nThe folder is an Obsidian vault: open it there to edit and see the full graph."),
            )
            .build();

        let views = gtk::Stack::new();
        views.set_vexpand(true);
        // Each view is as narrow as it can be, whatever the others need.
        views.set_hhomogeneous(false);
        views.add_named(&games_scroll, Some("games"));
        views.add_named(&map, Some("map"));
        views.add_named(&list_page, Some("list"));
        views.add_named(&empty, Some("empty"));

        let detail = gtk::Box::new(gtk::Orientation::Vertical, 12);
        detail.add_css_class("rv-reader-page");
        let reader = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&detail)
            .width_request(360)
            .build();
        reader.add_css_class("rv-reader");

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_start_child(Some(&views));
        paned.set_end_child(Some(&reader));
        paned.set_shrink_start_child(false);
        paned.set_shrink_end_child(false);
        paned.set_vexpand(true);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("rv-memory");
        root.append(&bar);
        root.append(&paned);

        let page = Rc::new(MemoryPage {
            root: root.upcast(),
            ctx,
            window: RefCell::new(None),
            toast,
            search,
            kind,
            game,
            game_model,
            game_slugs: RefCell::new(vec![]),
            count,
            as_map,
            views,
            view: Cell::new(View::Empty),
            paned,
            games,
            graph,
            legend,
            status,
            hidden: RefCell::new(BTreeSet::new()),
            left_out: Cell::new(0),
            mapped: RefCell::new(None),
            list,
            rows: RefCell::new(vec![]),
            reader,
            detail,
            current: RefCell::new(None),
            icons: RefCell::new(Icons::new()),
            picking: Cell::new(false),
            pick_failed: RefCell::new(None),
            stale: Cell::new(true),
            reload_pending: Cell::new(false),
            monitors: RefCell::new(vec![]),
            watched: RefCell::new(None),
            filling_games: Cell::new(false),
            asked: RefCell::new(None),
            on_game: RefCell::new(None),
            drawn: RefCell::new(None),
            env_name: RefCell::new(None),
        });
        let p = page.clone();
        page.root.connect_map(move |_| {
            if p.stale.get() {
                p.reload();
            }
        });
        let p = page.clone();
        page.search.connect_search_changed(move |_| p.reload());
        // Enter opens the best match.
        let p = page.clone();
        page.search.connect_activate(move |_| {
            let first = p.rows.borrow().first().cloned();
            if let (Some(f), false) = (first, p.search.text().trim().is_empty()) {
                p.show(&f);
            }
        });
        let p = page.clone();
        page.kind.connect_selected_notify(move |_| p.reload());
        let p = page.clone();
        page.as_map.connect_toggled(move |_| p.reload());
        let p = page.clone();
        page.game.connect_selected_notify(move |_| {
            if p.filling_games.get() {
                return;
            }
            // The open note stays only if it is about the chosen game.
            let game = p.selected_game();
            let keep = p.current.borrow().as_deref().is_some_and(|c| {
                game.as_deref()
                    .is_some_and(|g| c.split('/').next() == Some(g))
            });
            if !keep {
                *p.current.borrow_mut() = None;
            }
            p.reload();
            let f = p.on_game.borrow().clone();
            if let (Some(f), Some(g)) = (f, game) {
                f(&g);
            }
        });
        let p = page.clone();
        page.list.connect_row_activated(move |_, row| {
            let path = p.rows.borrow().get(row.index() as usize).cloned();
            if let Some(path) = path {
                p.show(&path);
            }
        });
        let p = Rc::downgrade(&page);
        page.graph.connect_pick(move |path| {
            let Some(p) = p.upgrade() else { return };
            match path {
                Some(path) => p.show(path),
                None => p.close_note(),
            }
        });
        // One card per game.
        let p = page.clone();
        every_game.connect_clicked(move |_| {
            p.search.set_text("");
            p.as_map.set_active(true);
            p.game.set_selected(0);
        });
        let p = page.clone();
        scan.connect_clicked(move |b| p.scan(b));
        let p = page.clone();
        vault.connect_clicked(move |_| p.open_vault());
        page.set_view(View::Empty);
        page
    }

    pub fn set_window(self: &Rc<Self>, w: &impl IsA<gtk::Window>) {
        *self.window.borrow_mut() = Some(w.clone().upcast());
        // Notes edited in Obsidian meanwhile: re-read when the window comes back.
        let me = Rc::downgrade(self);
        w.as_ref().connect_is_active_notify(move |w| {
            if let (true, Some(me)) = (w.is_active(), me.upgrade()) {
                me.reload_soon();
            }
        });
    }

    fn selected_game(&self) -> Option<String> {
        let i = self.game.selected() as usize;
        (i > 0)
            .then(|| self.game_slugs.borrow().get(i - 1).cloned())
            .flatten()
    }

    fn kind_filter(&self) -> Option<String> {
        let i = self.kind.selected() as usize;
        let kinds: Vec<&str> = KINDS.iter().copied().filter(|k| *k != "index").collect();
        (i > 0).then(|| kinds[i - 1].to_string())
    }

    /// The game selected in the sidebar. The sidebar says it again whenever it is rebuilt: only a change
    /// counts, or the page could not stay on every game.
    pub fn set_game(self: &Rc<Self>, slug: Option<&str>) {
        if self.asked.borrow().as_deref() == slug {
            return;
        }
        *self.asked.borrow_mut() = slug.map(String::from);
        self.pick_game(slug);
    }

    /// Shows a game (its row was clicked, one of its notes is wanted…).
    pub fn pick_game(self: &Rc<Self>, slug: Option<&str>) {
        let pos = slug
            .and_then(|s| self.game_slugs.borrow().iter().position(|g| g == s))
            .map(|i| i as u32 + 1);
        if let Some(p) = pos {
            if self.game.selected() != p {
                self.game.set_selected(p);
            }
        }
    }

    /// Called with the game chosen on the page, for the sidebar to follow.
    pub fn connect_game(&self, f: impl Fn(&str) + 'static) {
        *self.on_game.borrow_mut() = Some(Rc::new(f));
    }

    /// Called when the window refreshes (frequent): reloads only when the environment or its games changed.
    pub fn env_changed(self: &Rc<Self>) {
        let name = self.env().map(|e| e.name);
        let slugs: Vec<String> = name
            .as_deref()
            .map(|n| games::list_active(&self.ctx.borrow().db, Some(n)).unwrap_or_default())
            .unwrap_or_default()
            .into_iter()
            .map(|g| g.slug)
            .collect();
        if *self.env_name.borrow() != name {
            *self.current.borrow_mut() = None;
            *self.watched.borrow_mut() = None;
        } else if *self.game_slugs.borrow() == slugs {
            return;
        }
        self.reload();
    }

    /// Debounced reload (file monitor events come in bursts).
    pub fn reload_soon(self: &Rc<Self>) {
        if self.reload_pending.replace(true) {
            return;
        }
        let me = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            me.reload_pending.set(false);
            me.reload();
        });
    }

    fn env(&self) -> Option<Environment> {
        self.ctx.borrow().config.default_environment().cloned()
    }

    fn fill_games(&self, env: &str) {
        let list = games::list_active(&self.ctx.borrow().db, Some(env)).unwrap_or_default();
        let slugs: Vec<String> = list.iter().map(|g| g.slug.clone()).collect();
        if *self.game_slugs.borrow() == slugs {
            return;
        }
        // The first time, the game the sidebar asked for before there was a list.
        let keep = if self.game_slugs.borrow().is_empty() {
            self.asked.borrow().clone()
        } else {
            self.selected_game()
        };
        self.filling_games.set(true);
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
        *self.game_slugs.borrow_mut() = slugs;
        self.game.set_selected(pos);
        self.filling_games.set(false);
    }

    /// Watches the vault root and its first-level folders (games, modules are one level below).
    fn watch(self: &Rc<Self>, root: &std::path::Path) {
        if self.watched.borrow().as_deref() == Some(root) {
            return;
        }
        let mut mons = vec![];
        let mut dirs = vec![root.to_path_buf()];
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && !e.file_name().to_string_lossy().starts_with('.') {
                    dirs.push(p.join("modules"));
                    dirs.push(p);
                }
            }
        }
        for d in dirs.into_iter().filter(|d| d.is_dir()) {
            if let Ok(m) = gio::File::for_path(&d)
                .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            {
                let me = Rc::downgrade(self);
                m.connect_changed(move |_, _, _, _| {
                    if let Some(me) = me.upgrade() {
                        if me.root.is_mapped() {
                            me.reload_soon();
                        } else {
                            me.stale.set(true);
                        }
                    }
                });
                mons.push(m);
            }
        }
        *self.monitors.borrow_mut() = mons;
        *self.watched.borrow_mut() = Some(root.to_path_buf());
    }

    /// Lays the page out for a view: the note beside the map comes and goes with the chosen point, the
    /// one beside the list is always there.
    fn set_view(&self, v: View) {
        let before = self.view.replace(v);
        self.views.set_visible_child_name(match v {
            View::Games => "games",
            View::Map => "map",
            View::List => "list",
            View::Empty => "empty",
        });
        self.paned.set_resize_start_child(v != View::List);
        self.paned.set_resize_end_child(v == View::List);
        let reader = v == View::List || (v == View::Map && self.current.borrow().is_some());
        let came = reader && !self.reader.is_visible();
        self.reader.set_visible(reader);
        if v == View::List && (before != v || came) {
            self.paned.set_position(400);
        } else if v == View::Map && reader && (before != v || came) {
            let w = self.paned.width();
            if w > 0 {
                self.paned.set_position((w - 460).max(w / 2));
            } else {
                // Not laid out yet: the reader's natural width does.
                self.reader.set_width_request(440);
            }
        }
    }

    /// Runs the search again (typing, filters, vault or environment change).
    pub fn reload(self: &Rc<Self>) {
        if !self.root.is_mapped() {
            self.stale.set(true);
            return;
        }
        self.stale.set(false);
        *self.env_name.borrow_mut() = self.env().map(|e| e.name);
        let Some(env) = self.env() else {
            self.count.set_text("");
            *self.current.borrow_mut() = None;
            self.set_view(View::Empty);
            return;
        };
        self.fill_games(&env.name);
        let root = memory::vault(&env);
        self.watch(&root);
        *self.icons.borrow_mut() = noteicons::load(&env);
        let game = self.selected_game();
        let searching = !self.search.text().trim().is_empty();
        let as_map = self.as_map.is_active();
        let hits = {
            let ctx = self.ctx.borrow();
            memory::search(
                &ctx.db,
                &env,
                &Query {
                    text: self.search.text().to_string(),
                    game: game.clone(),
                    kind: if as_map { None } else { self.kind_filter() },
                    limit: 300,
                    include_outdated: false,
                    employee: None,
                },
            )
        };
        let hits = match hits {
            Ok(h) => h,
            Err(e) => {
                self.count.set_text(&format!("{e:#}"));
                return;
            }
        };
        let view = match (&game, as_map) {
            (Some(_), true) => View::Map,
            // A search over every game: its results.
            (None, true) if !searching => View::Games,
            _ => View::List,
        };
        let found: Option<HashSet<String>> =
            searching.then(|| hits.iter().map(|h| h.note.path.clone()).collect());
        let n = hits.len();
        *self.rows.borrow_mut() = hits.iter().map(|h| h.note.path.clone()).collect();
        let view = match view {
            View::Games => self.fill_cards(&env),
            View::Map => {
                self.graph.set_found(found);
                self.fill_map(&env, game.as_deref().unwrap_or_default())
            }
            v => {
                self.set_rows(&env, hits, game.is_none());
                v
            }
        };
        self.count.set_text(&if searching {
            tr!("{n} found", n)
        } else {
            tr!("{n} notes", n)
        });
        // Keep the open note up to date (it may have been edited in Obsidian).
        let cur = self.current.borrow().clone();
        self.set_view(view);
        match cur {
            Some(p) if matches!(view, View::Map | View::List) => self.show(&p),
            _ => self.no_note(),
        }
        self.pick_icons(&env, game);
    }

    /// One card per game: what its memory holds. Says which view fits.
    fn fill_cards(self: &Rc<Self>, env: &Environment) -> View {
        let (list, mut sums) = {
            let ctx = self.ctx.borrow();
            (
                games::list_active(&ctx.db, Some(&env.name)).unwrap_or_default(),
                notemap::summaries(&ctx.db, env).unwrap_or_default(),
            )
        };
        if list.is_empty() {
            return View::Empty;
        }
        self.games.remove_all();
        for g in list {
            let sum = sums.remove(&g.slug).unwrap_or_default();
            self.games.insert(&self.game_card(env, &g, &sum), -1);
        }
        View::Games
    }

    fn game_card(
        self: &Rc<Self>,
        env: &Environment,
        g: &games::Game,
        sum: &notemap::Summary,
    ) -> gtk::Button {
        let icons = self.icons.borrow();
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        head.append(&badge(
            &noteicons::shown(&icons, &memory::index_path(g), Some("index")),
            "index",
            "rv-badge-big",
        ));
        let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
        names.set_valign(gtk::Align::Center);
        names.set_hexpand(true);
        let title = text(&g.name, "rv-mem-game");
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        names.append(&title);
        let n = sum.about_game();
        names.append(&text(
            &match n {
                0 => tr!("Nothing written yet").to_string(),
                1 => tr!("1 note").to_string(),
                _ => tr!("{n} notes", n),
            },
            "rv-mem-sub",
        ));
        head.append(&names);

        let kinds: Vec<String> = LEGEND
            .iter()
            .filter_map(|k| {
                let n = *sum.kinds.get(*k).filter(|n| **n > 0)?;
                let (one, many) = kind_name(k);
                let (r, g, b) = crate::note_graph::kind_color(Some(k));
                let c = |v: f64| (v * 255.0) as u8;
                // Words that stay together: the line breaks between kinds.
                let words =
                    format!("{n} {}", if n > 1 { many } else { one }).replace(' ', "\u{a0}");
                Some(format!(
                    "<span foreground=\"#{:02x}{:02x}{:02x}\">⬤</span>\u{a0}{}",
                    c(r),
                    c(g),
                    c(b),
                    esc(&words)
                ))
            })
            .collect();
        let chips = text("", "rv-mem-kinds");
        chips.set_markup(&kinds.join("   "));
        chips.set_wrap(true);
        chips.set_max_width_chars(34);

        let b = gtk::Box::new(gtk::Orientation::Vertical, 14);
        b.append(&head);
        if n > 0 {
            b.append(&chips);
        }
        if let Some(l) = &sum.latest {
            let kind = known_kind(l.kind.as_deref());
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("rv-mem-latest");
            row.append(&gtk::Label::new(Some(&noteicons::shown(
                &icons,
                &l.path,
                Some(kind),
            ))));
            let t = text(&shown_title(env, l), "rv-mem-latest-title");
            t.set_ellipsize(gtk::pango::EllipsizeMode::End);
            t.set_hexpand(true);
            row.append(&t);
            if let Some(d) = &sum.latest_date {
                row.append(&text(d, "rv-mem-sub"));
            }
            b.append(&row);
        }
        let card = gtk::Button::new();
        card.add_css_class("flat");
        card.add_css_class("rv-mem-card");
        card.set_child(Some(&b));
        card.set_tooltip_text(Some(&tr!("Open the map of {name}", name = g.name)));
        let me = Rc::downgrade(self);
        let slug = g.slug.clone();
        card.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.pick_game(Some(&slug));
            }
        });
        card
    }

    /// The map of a game. Says which view fits.
    fn fill_map(self: &Rc<Self>, env: &Environment, slug: &str) -> View {
        let fresh = self.mapped.borrow().as_deref() != Some(slug);
        let map = {
            let ctx = self.ctx.borrow();
            let Ok(game) = games::get(&ctx.db, slug) else {
                return View::Empty;
            };
            let kinds = notemap::summaries(&ctx.db, env)
                .unwrap_or_default()
                .remove(slug)
                .unwrap_or_default()
                .kinds;
            if fresh {
                let mut hidden: BTreeSet<String> =
                    TEAM_KINDS.iter().map(|k| k.to_string()).collect();
                let modules = kinds.get("module").copied().unwrap_or(0);
                let others = LEGEND
                    .iter()
                    .filter(|k| **k != "module")
                    .any(|k| kinds.contains_key(*k));
                if modules > MANY_MODULES && others {
                    hidden.insert("module".into());
                }
                *self.hidden.borrow_mut() = hidden;
            }
            self.fill_legend(&kinds);
            if kinds.keys().all(|k| k == "index") {
                *self.mapped.borrow_mut() = None;
                return View::Empty;
            }
            notemap::build(
                &ctx.db,
                env,
                slug,
                &memory::index_path(&game),
                &self.hidden.borrow(),
                MAP_POINTS,
            )
            .map(|m| (m, game.name))
        };
        let (map, game_name) = match map {
            Ok(m) => m,
            Err(e) => {
                (self.toast)(&format!("{e:#}"));
                return View::Empty;
            }
        };
        *self.mapped.borrow_mut() = Some(slug.to_string());
        let icons = self.icons.borrow();
        let names = map
            .points
            .iter()
            .map(|p| {
                if p.hub {
                    game_name.clone()
                } else {
                    shown_title(env, &p.note)
                }
            })
            .collect();
        let emojis = map
            .points
            .iter()
            .map(|p| noteicons::shown(&icons, &p.note.path, p.note.kind.as_deref()))
            .collect();
        let left_out = map.left_out;
        self.graph.set_map(map, names, emojis, fresh);
        self.left_out.set(left_out);
        self.set_status();
        View::Map
    }

    fn set_status(&self) {
        let left_out = self.left_out.get();
        let mut parts = vec![];
        if !self.search.text().trim().is_empty() {
            parts.push(tr!("{n} found", n = self.rows.borrow().len()));
        }
        if self.picking.get() {
            let model = self.ctx.borrow().config.memory.icons_model.clone();
            parts.push(tr!("{model} is picking the emojis…", model));
        } else if let Some(e) = &*self.pick_failed.borrow() {
            parts.push(tr!("The emojis could not be picked: {e}", e));
        }
        if left_out > 0 {
            parts.push(tr!(
                "{n} notes do not fit on the map: hide a kind, or look in the list",
                n = left_out
            ));
        }
        self.status.set_text(&parts.join(" · "));
        self.status.set_tooltip_text(Some(&parts.join("\n")));
        self.status.set_visible(!parts.is_empty());
    }

    /// The kinds of the game's notes: their colour, how many, and whether the map shows them.
    fn fill_legend(self: &Rc<Self>, kinds: &std::collections::BTreeMap<String, usize>) {
        self.legend.remove_all();
        let count = |ks: &[&str]| -> usize { ks.iter().filter_map(|k| kinds.get(*k)).sum() };
        // Kinds RoVibe does not know are notes.
        let odd: usize = kinds
            .iter()
            .filter(|(k, _)| !KINDS.contains(&k.as_str()))
            .map(|(_, n)| n)
            .sum();
        let mut entries: Vec<(&str, Vec<String>, usize)> = LEGEND
            .iter()
            .map(|k| {
                let mut ks = vec![k.to_string()];
                let mut n = count(&[k]);
                if *k == "note" {
                    ks.extend(
                        kinds
                            .keys()
                            .filter(|x| !KINDS.contains(&x.as_str()))
                            .cloned(),
                    );
                    n += odd;
                }
                (*k, ks, n)
            })
            .collect();
        entries.push((
            "report",
            TEAM_KINDS.iter().map(|k| k.to_string()).collect(),
            count(&TEAM_KINDS),
        ));
        for (kind, all, n) in entries.into_iter().filter(|e| e.2 > 0) {
            let name = kind_name(kind).1;
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("rv-legend-dot");
            dot.add_css_class(&format!("rv-kind-{kind}"));
            dot.set_valign(gtk::Align::Center);
            row.append(&dot);
            row.append(&gtk::Label::new(Some(&format!("{name} {n}"))));
            let b = gtk::ToggleButton::new();
            b.set_child(Some(&row));
            b.set_active(!self.hidden.borrow().contains(kind));
            b.set_tooltip_text(Some(&tr!("Show or hide on the map: {name}", name)));
            let me = Rc::downgrade(self);
            b.connect_toggled(move |b| {
                let Some(me) = me.upgrade() else { return };
                {
                    let mut hidden = me.hidden.borrow_mut();
                    for k in &all {
                        if b.is_active() {
                            hidden.remove(k);
                        } else {
                            hidden.insert(k.clone());
                        }
                    }
                }
                // Not from inside the button's signal: the legend is rebuilt.
                me.reload_soon();
            });
            self.legend.insert(&b, -1);
        }
        // The chips take the clicks, not the empty cells between them.
        let mut c = self.legend.first_child();
        while let Some(w) = c {
            w.set_focusable(false);
            w.set_halign(gtk::Align::Start);
            c = w.next_sibling();
        }
    }

    /// Lets the small model pick the emojis that are missing, a batch at a time: the chosen game's
    /// notes, or only the games themselves when every game is shown.
    fn pick_icons(self: &Rc<Self>, env: &Environment, game: Option<String>) {
        if self.picking.get()
            || self.pick_failed.borrow().is_some()
            || !matches!(self.view.get(), View::Map | View::Games)
        {
            return;
        }
        let limit = {
            let ctx = self.ctx.borrow();
            if !ctx.config.memory.icons {
                return;
            }
            let w = noteicons::waiting(&ctx.db, env, game.as_deref(), &self.icons.borrow())
                .unwrap_or_default();
            match game {
                // The kinds the map hides wait until they are shown (hundreds of scripts, maybe); the
                // scripts come last, so the first ones are the others.
                Some(_) if self.hidden.borrow().contains("module") => {
                    w.iter().filter(|w| w.kind != "module").count()
                }
                Some(_) => w.len(),
                None => w.iter().filter(|w| w.kind == "index").count(),
            }
            .min(noteicons::BATCH)
        };
        if limit == 0 {
            return;
        }
        self.picking.set(true);
        self.set_status();
        let mut args: Vec<String> = vec![
            "memory".into(),
            "icons".into(),
            "--env".into(),
            env.name.clone(),
            "--limit".into(),
            limit.to_string(),
        ];
        if let Some(g) = game {
            args.extend(["--game".into(), g]);
        }
        let me = Rc::downgrade(self);
        run_rovibe(args, move |r| {
            let Some(me) = me.upgrade() else { return };
            me.picking.set(false);
            if let Err(e) = r {
                *me.pick_failed.borrow_mut() = Some(e);
            }
            // Shows them, and asks for the next batch if there is one.
            me.reload();
        });
    }

    fn set_rows(&self, env: &Environment, hits: Vec<memory::Hit>, every_game: bool) {
        self.list.remove_all();
        let icons = self.icons.borrow();
        for h in hits {
            let kind = known_kind(h.note.kind.as_deref());
            let b = gtk::Box::new(gtk::Orientation::Vertical, 3);
            b.set_hexpand(true);
            let title = text(&shown_title(env, &h.note), "rv-note-title");
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            b.append(&title);
            let meta = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let chip = gtk::Label::new(Some(kind_name(kind).0));
            chip.add_css_class("rv-kind-chip");
            chip.add_css_class(&format!("rv-kind-{kind}"));
            meta.append(&chip);
            let about: Vec<String> = [
                every_game.then(|| {
                    h.note
                        .game
                        .clone()
                        .unwrap_or_else(|| tr!("every game").to_string())
                }),
                h.updated.clone(),
            ]
            .into_iter()
            .flatten()
            .collect();
            let sub = text(&about.join(" · "), "rv-mem-sub");
            sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
            meta.append(&sub);
            b.append(&meta);
            if !h.snippet.trim().is_empty() {
                let snip = text(&h.snippet.replace(['«', '»'], ""), "rv-note-snippet");
                snip.set_wrap(true);
                snip.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                snip.set_lines(2);
                snip.set_ellipsize(gtk::pango::EllipsizeMode::End);
                b.append(&snip);
            }
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row.append(&badge(
                &noteicons::shown(&icons, &h.note.path, Some(kind)),
                kind,
                "rv-badge-small",
            ));
            row.append(&b);
            row.set_tooltip_text(Some(&h.note.path));
            self.list.append(&row);
        }
    }

    fn clear_detail(&self) {
        *self.drawn.borrow_mut() = None;
        while let Some(c) = self.detail.first_child() {
            self.detail.remove(&c);
        }
    }

    /// No note is open: the reader leaves the map, and says so beside the list.
    fn no_note(&self) {
        self.clear_detail();
        *self.current.borrow_mut() = None;
        self.graph.select(None);
        self.list.unselect_all();
        let l = gtk::Label::new(Some(tr!("Choose a note to read it here.")));
        l.add_css_class("rv-mem-sub");
        l.set_vexpand(true);
        self.detail.append(&l);
    }

    fn close_note(&self) {
        self.no_note();
        self.set_view(self.view.get());
    }

    /// Opens a note now, or when the page is next shown.
    pub fn open_note(self: &Rc<Self>, path: &str) {
        // Its game's map, when the page knows the game.
        let game = path.split('/').next();
        if self.game_slugs.borrow().is_empty() {
            *self.asked.borrow_mut() = game.map(String::from);
        }
        self.pick_game(game);
        *self.current.borrow_mut() = Some(path.to_string());
        if self.root.is_mapped() {
            self.reload();
        } else {
            *self.env_name.borrow_mut() = self.env().map(|e| e.name);
            self.stale.set(true);
        }
    }

    /// Opens a note beside the map or the list.
    pub fn show(self: &Rc<Self>, path: &str) {
        let Some(env) = self.env() else { return };
        let note = {
            let ctx = self.ctx.borrow();
            memory::read(&ctx.db, &ctx.config, &env, path)
        };
        let note = match note {
            Ok(n) => n,
            Err(_) => return self.close_note(),
        };
        let same = self.current.borrow().as_deref() == Some(note.path.as_str());
        *self.current.borrow_mut() = Some(note.path.clone());
        let emojis: Vec<String> = {
            let icons = self.icons.borrow();
            [(&note.path, &note.kind)]
                .into_iter()
                .chain(
                    note.links
                        .iter()
                        .chain(&note.backlinks)
                        .map(|l| (&l.path, &l.kind)),
                )
                .map(|(p, k)| noteicons::shown(&icons, p, k.as_deref()))
                .collect()
        };
        let drawn = Some((note.clone(), emojis));
        if *self.drawn.borrow() != drawn {
            self.clear_detail();
            self.build_detail(&env, &note);
            *self.drawn.borrow_mut() = drawn;
        }
        if !same {
            self.reader.vadjustment().set_value(0.0);
        }
        self.graph.select(Some(&note.path));
        self.set_view(self.view.get());
        let row = self.rows.borrow().iter().position(|p| *p == note.path);
        match row.and_then(|i| self.list.row_at_index(i as i32)) {
            Some(r) => self.list.select_row(Some(&r)),
            None => self.list.unselect_all(),
        }
    }

    fn link_button(self: &Rc<Self>, env: &Environment, r: &NoteRef) -> gtk::Button {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        row.append(&gtk::Label::new(Some(&noteicons::shown(
            &self.icons.borrow(),
            &r.path,
            r.kind.as_deref(),
        ))));
        let l = gtk::Label::new(Some(&shown_title(env, r)));
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_max_width_chars(30);
        row.append(&l);
        let b = gtk::Button::new();
        b.set_child(Some(&row));
        b.set_halign(gtk::Align::Start);
        b.add_css_class("rv-note-link");
        b.set_tooltip_text(Some(&r.path));
        let me = Rc::downgrade(self);
        let p = r.path.clone();
        b.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                // Not from inside the button's signal: showing a note removes the button.
                let p = p.clone();
                glib::idle_add_local_once(move || me.show(&p));
            }
        });
        b
    }

    fn links_row(
        self: &Rc<Self>,
        env: &Environment,
        label: &str,
        refs: &[NoteRef],
        extra: &[String],
    ) {
        if refs.is_empty() && extra.is_empty() {
            return;
        }
        self.detail.append(&text(label, "rv-reader-head"));
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(8)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        for r in refs {
            flow.insert(&self.link_button(env, r), -1);
        }
        for u in extra {
            let x = gtk::Label::new(Some(&tr!("{u} (no note yet)", u)));
            x.add_css_class("rv-mem-sub");
            x.set_ellipsize(gtk::pango::EllipsizeMode::End);
            flow.insert(&x, -1);
        }
        self.detail.append(&flow);
    }

    /// The note's emoji: click it to pick another one.
    fn icon_button(self: &Rc<Self>, env: &Environment, n: &Note, kind: &str) -> gtk::Button {
        let b = gtk::Button::new();
        b.set_child(Some(&badge(
            &noteicons::shown(&self.icons.borrow(), &n.path, Some(kind)),
            kind,
            "rv-badge-big",
        )));
        b.add_css_class("flat");
        b.add_css_class("rv-icon-button");
        b.set_valign(gtk::Align::Start);
        b.set_tooltip_text(Some(tr!("Change its emoji")));
        let me = Rc::downgrade(self);
        let (env, path) = (env.clone(), n.path.clone());
        b.connect_clicked(move |b| {
            // Made on demand: the chooser loads every emoji there is.
            let c = gtk::EmojiChooser::new();
            c.set_parent(b);
            let (me, env, path) = (me.clone(), env.clone(), path.clone());
            c.connect_emoji_picked(move |_, e| {
                let Some(me) = me.upgrade() else { return };
                if let Err(e) = noteicons::choose(&env, &path, Some(e)) {
                    (me.toast)(&format!("{e:#}"));
                }
                me.reload_soon();
            });
            // Not from inside its own signal; and before the button goes away with the note.
            c.connect_closed(|c| {
                let c = c.clone();
                glib::idle_add_local_once(move || c.unparent());
            });
            c.popup();
        });
        b
    }

    fn build_detail(self: &Rc<Self>, env: &Environment, n: &Note) {
        let kind = known_kind(n.kind.as_deref());
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        head.append(&self.icon_button(env, n, kind));
        let names = gtk::Box::new(gtk::Orientation::Vertical, 6);
        names.set_hexpand(true);
        names.set_valign(gtk::Align::Center);
        let title = text(
            &shown_title(
                env,
                &NoteRef {
                    path: n.path.clone(),
                    title: n.title.clone(),
                    game: n.game.clone(),
                    kind: n.kind.clone(),
                },
            ),
            "rv-reader-title",
        );
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        names.append(&title);
        let meta = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let chip = gtk::Label::new(Some(kind_name(kind).0));
        chip.add_css_class("rv-kind-chip");
        chip.add_css_class(&format!("rv-kind-{kind}"));
        chip.set_valign(gtk::Align::Start);
        meta.append(&chip);
        let about: Vec<String> = [
            n.updated.clone().map(|u| tr!("updated {u}", u)),
            n.by.as_deref()
                .filter(|b| *b != "user")
                .map(|b| b.strip_prefix("agent:").unwrap_or(b))
                .map(|b| tr!("by {b}", b)),
            n.generated
                .then(|| tr!("written by the module scan").to_string()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let sub = text(&about.join(" · "), "rv-mem-sub");
        sub.set_wrap(true);
        meta.append(&sub);
        names.append(&meta);
        head.append(&names);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("flat");
        close.add_css_class("circular");
        close.set_valign(gtk::Align::Start);
        close.set_tooltip_text(Some(tr!("Close")));
        let me = Rc::downgrade(self);
        close.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                glib::idle_add_local_once(move || me.close_note());
            }
        });
        head.append(&close);
        self.detail.append(&head);

        let body = display_body(&n.body);
        if !body.is_empty() {
            let view = crate::markdown::view(&link_notes(&body));
            view.add_css_class("rv-note-body");
            self.follow_links(&view);
            self.detail.append(&view);
        }

        self.links_row(env, tr!("Links to"), &n.links, &n.unresolved);
        self.links_row(env, tr!("Linked from"), &n.backlinks, &[]);

        let small = |s: String| {
            let l = text(&s, "rv-mem-sub");
            l.set_wrap(true);
            l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            l.set_selectable(true);
            self.detail.append(&l);
        };
        if !n.tags.is_empty() {
            small(format!("#{}", n.tags.join(" #")));
        }
        if !n.files.is_empty() {
            small(tr!("Files: {v1}", v1 = n.files.join(", ")));
        }
        if !n.assets.is_empty() {
            small(tr!(
                "Assets: {v1}",
                v1 = n
                    .assets
                    .iter()
                    .map(|a| format!("#{} {} ({})", a.id, a.name, a.kind))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        self.detail.append(&self.open_buttons(env, n));
    }

    fn open_buttons(self: &Rc<Self>, env: &Environment, n: &Note) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.set_margin_top(6);
        let obsidian = gtk::Button::with_label(tr!("Open in Obsidian"));
        let uri = memory::obsidian_uri(env, &n.path);
        obsidian.set_tooltip_text(Some(&uri));
        let me = self.clone();
        obsidian.connect_clicked(move |_| {
            let w = me.window.borrow().clone();
            let me2 = me.clone();
            gtk::UriLauncher::new(&uri).launch(w.as_ref(), gio::Cancellable::NONE, move |r| {
                if r.is_err() {
                    (me2.toast)(
                        tr!("Obsidian is not installed (or does not know this vault yet: open the vault folder in Obsidian once)"),
                    );
                }
            });
        });
        let edit = gtk::Button::from_icon_name("document-edit-symbolic");
        edit.set_tooltip_text(Some(tr!("Open the Markdown file in your editor")));
        let file = n.file.clone();
        let me = self.clone();
        edit.connect_clicked(move |_| {
            let w = me.window.borrow().clone();
            let me2 = me.clone();
            gtk::FileLauncher::new(Some(&gio::File::for_path(&file))).launch(
                w.as_ref(),
                gio::Cancellable::NONE,
                move |r| {
                    if let Err(e) = r {
                        (me2.toast)(&e.to_string());
                    }
                },
            );
        });
        row.append(&obsidian);
        row.append(&edit);
        row
    }

    /// Makes the links to other notes work in every label under `w`.
    fn follow_links(self: &Rc<Self>, w: &gtk::Widget) {
        if let Some(l) = w.downcast_ref::<gtk::Label>() {
            let me = Rc::downgrade(self);
            l.connect_activate_link(move |_, uri| {
                let Some(target) = uri.strip_prefix("note:") else {
                    return glib::Propagation::Proceed; // a web link: the default handler opens it
                };
                if let Some(me) = me.upgrade() {
                    me.follow(target);
                }
                glib::Propagation::Stop
            });
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            self.follow_links(&x);
            c = x.next_sibling();
        }
    }

    fn follow(self: &Rc<Self>, target: &str) {
        let found = {
            let ctx = self.ctx.borrow();
            self.env()
                .and_then(|e| memory::find(&ctx.db, &e.name, target).ok().flatten())
        };
        if found.is_some() {
            let (me, t) = (self.clone(), target.to_string());
            glib::idle_add_local_once(move || me.show(&t));
        } else {
            (self.toast)(&tr!("No note « {target} » yet", target));
        }
    }

    fn scan(self: &Rc<Self>, button: &gtk::Button) {
        let mut args: Vec<String> = vec!["memory".into(), "scan".into()];
        match self.selected_game() {
            Some(g) => args.extend(["--game".into(), g]),
            None => args.push("--all".into()),
        }
        button.set_sensitive(false);
        let b = button.clone();
        let me = self.clone();
        run_rovibe(args, move |r| {
            b.set_sensitive(true);
            match r {
                Ok(v) => {
                    let parts: Vec<String> = v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|x| match x.get("skipped") {
                            Some(s) => tr!(
                                "{v1}: skipped ({v2})",
                                v1 = x["game"].as_str().unwrap_or(""),
                                v2 = s.as_str().unwrap_or("")
                            ),
                            None => tr!(
                                "{v1}: {v2} modules, {v3} links",
                                v1 = x["game"].as_str().unwrap_or(""),
                                v2 = x["modules"],
                                v3 = x["links"]
                            ),
                        })
                        .collect();
                    (me.toast)(&parts.join(" · "));
                    *me.watched.borrow_mut() = None; // new folders to watch
                    me.reload();
                }
                Err(e) => (me.toast)(&e),
            }
        });
    }

    fn open_vault(self: &Rc<Self>) {
        let Some(env) = self.env() else { return };
        let dir = memory::vault(&env);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return (self.toast)(&e.to_string());
        }
        let w = self.window.borrow().clone();
        let me = self.clone();
        gtk::FileLauncher::new(Some(&gio::File::for_path(&dir))).launch(
            w.as_ref(),
            gio::Cancellable::NONE,
            move |r| {
                if let Err(e) = r {
                    (me.toast)(&e.to_string());
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_to_markup() {
        let m = md_to_pango(
            "### `src/a.luau`\n**Requires:** [[g/modules/Data|Data]], [[Economy]] & <x>\n- one\n```\nlocal a = b < c\n```",
        );
        assert_eq!(
            m,
            "<span weight=\"bold\" size=\"medium\"><tt>src/a.luau</tt></span>\n\
             <b>Requires:</b> <a href=\"note:g/modules/Data\">Data</a>, <a href=\"note:Economy\">Economy</a> &amp; &lt;x&gt;\n\
             \x20\x20• one\n<tt>local a = b &lt; c</tt>"
        );
    }

    #[test]
    fn wikilinks_become_links() {
        assert_eq!(
            link_notes(
                "See [[g/Shop|the [new] shop]], `[[code]]` and ![[a/Data#Top]].\n```\n[[x]]\n```\n[[Late]]"
            ),
            "See [the new shop](<note:g/Shop>), `[[code]]` and [Data#Top](<note:a/Data>).\n```\n[[x]]\n```\n[Late](<note:Late>)"
        );
    }

    #[test]
    fn body_hides_markers() {
        let b =
            "<!-- rovibe:scan:begin (x) -->\nModule of [[A]]\n<!-- rovibe:scan:end -->\n\nMine.\n";
        assert_eq!(display_body(b), "Module of [[A]]\n\nMine.");
    }
}
