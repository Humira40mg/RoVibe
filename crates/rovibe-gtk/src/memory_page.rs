//! "Memory" page (plan §6.6): search the game memory vault, read a note with its links and
//! backlinks (clickable), a small graph of its neighbourhood, open it in Obsidian or in an editor,
//! and map a game's script modules (`rovibe memory scan`, run in the background).
//!
//! The vault is plain Markdown that the user may edit in Obsidian at any time: the page re-reads it
//! (only changed files) when it is shown, when the window gets the focus, and when a file monitor on
//! the vault's folders fires.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::games;
use rovibe_core::memory::{self, Graph, KINDS, Note, Query};

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

/// Notes shown in the graph around the selected one.
const GRAPH_NODES: usize = 40;

fn kind_color(kind: Option<&str>) -> (f64, f64, f64) {
    match kind.unwrap_or("note") {
        "system" => (0.38, 0.63, 0.92),
        "module" => (0.55, 0.55, 0.60),
        "asset-set" => (0.86, 0.55, 0.85),
        "decision" => (0.97, 0.78, 0.30),
        "lesson" => (0.95, 0.45, 0.38),
        "update" => (0.45, 0.82, 0.55),
        "index" => (0.90, 0.90, 0.90),
        _ => (0.70, 0.75, 0.80),
    }
}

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
    list: gtk::ListBox,
    /// Note paths behind the list rows.
    rows: RefCell<Vec<String>>,
    detail: gtk::Box,
    current: RefCell<Option<String>>,
    graph: RefCell<Option<Graph>>,
    /// Node centres of the drawn graph, for clicks.
    graph_pos: RefCell<Vec<(f64, f64, String)>>,
    stale: Cell<bool>,
    reload_pending: Cell<bool>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    watched: RefCell<Option<std::path::PathBuf>>,
    filling_games: Cell<bool>,
    /// Environment of the last reload.
    env_name: RefCell<Option<String>>,
}

impl MemoryPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<MemoryPage> {
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(tr!("Search systems, modules, decisions, lessons…")));
        search.set_hexpand(true);
        let mut kinds = vec![tr!("All kinds")];
        kinds.extend(KINDS.iter().copied().filter(|k| *k != "index"));
        let kind = gtk::DropDown::from_strings(&kinds);
        let game_model = gtk::StringList::new(&[tr!("All games")]);
        let game = gtk::DropDown::builder().model(&game_model).build();
        let count = gtk::Label::new(None);
        count.add_css_class("dim-label");
        let scan = gtk::Button::with_label(tr!("Map the code"));
        scan.set_tooltip_text(Some(
            tr!("Write one note per script module of the chosen game (or every game), with its require/import links"),
        ));
        let vault = gtk::Button::from_icon_name("folder-open-symbolic");
        vault.set_tooltip_text(Some(tr!(
            "Open the vault folder (open it in Obsidian as a vault)"
        )));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.set_margin_top(8);
        bar.set_margin_bottom(8);
        bar.set_margin_start(12);
        bar.set_margin_end(12);
        for w in [
            search.upcast_ref::<gtk::Widget>(),
            kind.upcast_ref(),
            game.upcast_ref(),
            count.upcast_ref(),
            scan.upcast_ref(),
            vault.upcast_ref(),
        ] {
            bar.append(w);
        }

        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.add_css_class("rv-notes");
        let list_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .vexpand(true)
            .width_request(300)
            .build();

        let detail = gtk::Box::new(gtk::Orientation::Vertical, 8);
        detail.set_margin_top(12);
        detail.set_margin_bottom(12);
        detail.set_margin_start(12);
        detail.set_margin_end(12);
        let detail_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&detail)
            .hexpand(true)
            .build();

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_start_child(Some(&list_scroll));
        paned.set_end_child(Some(&detail_scroll));
        paned.set_resize_start_child(false);
        paned.set_shrink_start_child(false);
        paned.set_position(340);
        paned.set_vexpand(true);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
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
            list,
            rows: RefCell::new(vec![]),
            detail,
            current: RefCell::new(None),
            graph: RefCell::new(None),
            graph_pos: RefCell::new(vec![]),
            stale: Cell::new(true),
            reload_pending: Cell::new(false),
            monitors: RefCell::new(vec![]),
            watched: RefCell::new(None),
            filling_games: Cell::new(false),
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
        let p = page.clone();
        page.kind.connect_selected_notify(move |_| p.reload());
        let p = page.clone();
        page.game.connect_selected_notify(move |_| {
            if !p.filling_games.get() {
                p.reload();
            }
        });
        let p = page.clone();
        page.list.connect_row_activated(move |_, row| {
            let path = p.rows.borrow().get(row.index() as usize).cloned();
            if let Some(path) = path {
                p.show(&path);
            }
        });
        let p = page.clone();
        scan.connect_clicked(move |b| p.scan(b));
        let p = page.clone();
        vault.connect_clicked(move |_| p.open_vault());
        page.show_empty();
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

    /// Picks a game in the drop-down (the game selected in the sidebar).
    pub fn set_game(self: &Rc<Self>, slug: Option<&str>) {
        let pos = slug
            .and_then(|s| self.game_slugs.borrow().iter().position(|g| g == s))
            .map(|i| i as u32 + 1);
        if let Some(p) = pos {
            if self.game.selected() != p {
                self.game.set_selected(p);
            }
        }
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

    fn env(&self) -> Option<rovibe_core::config::Environment> {
        self.ctx.borrow().config.default_environment().cloned()
    }

    fn fill_games(&self, env: &str) {
        let list = games::list_active(&self.ctx.borrow().db, Some(env)).unwrap_or_default();
        let slugs: Vec<String> = list.iter().map(|g| g.slug.clone()).collect();
        if *self.game_slugs.borrow() == slugs {
            return;
        }
        let keep = self.selected_game();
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
            self.set_rows(vec![]);
            self.show_empty();
            return;
        };
        self.fill_games(&env.name);
        let root = memory::vault(&env);
        self.watch(&root);
        let hits = {
            let ctx = self.ctx.borrow();
            memory::search(
                &ctx.db,
                &env,
                &Query {
                    text: self.search.text().to_string(),
                    game: self.selected_game(),
                    kind: self.kind_filter(),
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
        let total: i64 = self
            .ctx
            .borrow()
            .db
            .query_row(
                "SELECT count(*) FROM memory_note WHERE environment = ?1",
                [&env.name],
                |r| r.get(0),
            )
            .unwrap_or(0);
        self.count.set_text(&format!("{} / {total}", hits.len()));
        self.set_rows(hits);
        // Keep the open note up to date (it may have been edited in Obsidian).
        let cur = self.current.borrow().clone();
        match cur {
            Some(p) => self.show(&p),
            None => self.show_empty(),
        }
    }

    fn set_rows(&self, hits: Vec<memory::Hit>) {
        while let Some(r) = self.list.row_at_index(0) {
            self.list.remove(&r);
        }
        let mut paths = vec![];
        for h in hits {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let title = gtk::Label::new(Some(&h.note.title));
            title.set_xalign(0.0);
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.add_css_class("heading");
            let meta = [
                h.note.kind.clone(),
                Some(
                    h.note
                        .game
                        .clone()
                        .unwrap_or_else(|| memory::SHARED.to_string()),
                ),
                h.updated.clone(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let sub = gtk::Label::new(Some(&meta));
            sub.set_xalign(0.0);
            sub.add_css_class("caption");
            sub.add_css_class("dim-label");
            let snip = gtk::Label::new(Some(&h.snippet.replace(['«', '»'], "")));
            snip.set_xalign(0.0);
            snip.set_wrap(true);
            snip.set_lines(2);
            snip.set_ellipsize(gtk::pango::EllipsizeMode::End);
            snip.add_css_class("caption");
            b.append(&title);
            b.append(&sub);
            if !h.snippet.trim().is_empty() {
                b.append(&snip);
            }
            b.set_tooltip_text(Some(&h.note.path));
            self.list.append(&b);
            paths.push(h.note.path);
        }
        *self.rows.borrow_mut() = paths;
    }

    fn clear_detail(&self) {
        while let Some(c) = self.detail.first_child() {
            self.detail.remove(&c);
        }
    }

    fn show_empty(&self) {
        self.clear_detail();
        *self.current.borrow_mut() = None;
        let s = adw::StatusPage::builder()
            .icon_name("x-office-document-symbolic")
            .title(tr!("Game memory"))
            .description(
                tr!("Markdown notes on each game's systems, script modules, decisions and lessons, written by \
                 you and by agents. Agents search it before building something and get a short briefing \
                 when they start.\n\nThe folder is an Obsidian vault: open it there to edit and see the full graph."),
            )
            .vexpand(true)
            .build();
        self.detail.append(&s);
    }

    /// Opens a note now, or when the page is next shown.
    pub fn open_note(self: &Rc<Self>, path: &str) {
        if self.root.is_mapped() {
            self.show(path);
        } else {
            *self.current.borrow_mut() = Some(path.to_string());
            *self.env_name.borrow_mut() = self.env().map(|e| e.name);
            self.stale.set(true);
        }
    }

    /// Opens a note in the detail pane.
    pub fn show(self: &Rc<Self>, path: &str) {
        let Some(env) = self.env() else { return };
        let note = {
            let ctx = self.ctx.borrow();
            memory::read(&ctx.db, &ctx.config, &env, path)
        };
        let note = match note {
            Ok(n) => n,
            Err(_) => return self.show_empty(),
        };
        let graph = {
            let ctx = self.ctx.borrow();
            memory::related(&ctx.db, &env, &note.path, 1, GRAPH_NODES).ok()
        };
        *self.current.borrow_mut() = Some(note.path.clone());
        *self.graph.borrow_mut() = graph;
        self.clear_detail();
        self.build_detail(&env, &note);
        if let Some(i) = self.rows.borrow().iter().position(|p| *p == note.path) {
            if let Some(r) = self.list.row_at_index(i as i32) {
                self.list.select_row(Some(&r));
            }
        }
    }

    fn link_button(self: &Rc<Self>, r: &memory::NoteRef) -> gtk::Button {
        let b = gtk::Button::with_label(&r.title);
        b.add_css_class("rv-note-link");
        b.set_tooltip_text(Some(&r.path));
        let me = self.clone();
        let p = r.path.clone();
        b.connect_clicked(move |_| me.show(&p));
        b
    }

    fn links_row(self: &Rc<Self>, label: &str, refs: &[memory::NoteRef], extra: &[String]) {
        if refs.is_empty() && extra.is_empty() {
            return;
        }
        let l = gtk::Label::new(Some(label));
        l.set_xalign(0.0);
        l.add_css_class("heading");
        self.detail.append(&l);
        let flow = gtk::FlowBox::new();
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_max_children_per_line(8);
        flow.set_column_spacing(4);
        flow.set_row_spacing(4);
        for r in refs {
            flow.insert(&self.link_button(r), -1);
        }
        for u in extra {
            let x = gtk::Label::new(Some(&tr!("{u} (no note yet)", u)));
            x.add_css_class("dim-label");
            flow.insert(&x, -1);
        }
        self.detail.append(&flow);
    }

    fn build_detail(self: &Rc<Self>, env: &rovibe_core::config::Environment, n: &Note) {
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let title = gtk::Label::new(Some(&n.title));
        title.add_css_class("title-2");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        title.set_wrap(true);
        head.append(&title);
        let obsidian = gtk::Button::with_label(tr!("Open in Obsidian"));
        obsidian.set_tooltip_text(Some(&memory::obsidian_uri(env, &n.path)));
        let uri = memory::obsidian_uri(env, &n.path);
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
        head.append(&obsidian);
        head.append(&edit);
        self.detail.append(&head);

        let meta: Vec<String> = [
            Some(n.path.clone()),
            n.kind.clone(),
            (!n.tags.is_empty()).then(|| format!("#{}", n.tags.join(" #"))),
            n.updated.clone().map(|u| tr!("updated {u}", u)),
            n.by.clone().map(|b| tr!("by {b}", b)),
            n.generated
                .then(|| tr!("written by the module scan").to_string()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let m = gtk::Label::new(Some(&meta.join(" · ")));
        m.set_xalign(0.0);
        m.set_wrap(true);
        m.add_css_class("dim-label");
        m.set_selectable(true);
        self.detail.append(&m);
        if !n.files.is_empty() {
            let f = gtk::Label::new(Some(&tr!("Files: {v1}", v1 = n.files.join(", "))));
            f.set_xalign(0.0);
            f.set_wrap(true);
            f.add_css_class("caption");
            f.set_selectable(true);
            self.detail.append(&f);
        }
        if !n.assets.is_empty() {
            let a = gtk::Label::new(Some(&tr!(
                "Assets: {v1}",
                v1 = n
                    .assets
                    .iter()
                    .map(|a| format!("#{} {} ({})", a.id, a.name, a.kind))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
            a.set_xalign(0.0);
            a.set_wrap(true);
            a.add_css_class("caption");
            self.detail.append(&a);
        }

        let text = self.body_label(&display_body(&n.body));
        let frame = gtk::Frame::new(None);
        frame.set_child(Some(&text));
        self.detail.append(&frame);

        self.links_row(tr!("Links to"), &n.links, &n.unresolved);
        self.links_row(tr!("Linked from"), &n.backlinks, &[]);

        if self
            .graph
            .borrow()
            .as_ref()
            .is_some_and(|g| g.nodes.len() > 1)
        {
            let l = gtk::Label::new(Some(tr!("Neighbourhood")));
            l.set_xalign(0.0);
            l.add_css_class("heading");
            self.detail.append(&l);
            self.detail.append(&self.graph_view());
        }
    }

    /// The body as Pango markup (a Markdown subset), its [[wikilinks]] clickable.
    fn body_label(self: &Rc<Self>, body: &str) -> gtk::Label {
        let l = gtk::Label::new(None);
        l.set_markup(&md_to_pango(body));
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_yalign(0.0);
        l.set_selectable(true);
        l.add_css_class("rv-note-body");
        let me = Rc::downgrade(self);
        l.connect_activate_link(move |_, uri| {
            let Some(target) = uri.strip_prefix("note:") else {
                return glib::Propagation::Proceed; // a web link: the default handler opens it
            };
            let Some(me) = me.upgrade() else {
                return glib::Propagation::Stop;
            };
            let found = {
                let ctx = me.ctx.borrow();
                me.env()
                    .and_then(|e| memory::find(&ctx.db, &e.name, target).ok().flatten())
            };
            if found.is_some() {
                let t = target.to_string();
                glib::idle_add_local_once(move || me.show(&t));
            } else {
                (me.toast)(&tr!("No note « {target} » yet", target));
            }
            glib::Propagation::Stop
        });
        l
    }

    /// The note in the middle, the notes it links to or that link to it around it.
    fn graph_view(self: &Rc<Self>) -> gtk::DrawingArea {
        let area = gtk::DrawingArea::new();
        area.set_content_height(260);
        area.set_hexpand(true);
        area.add_css_class("rv-graph");
        let me = Rc::downgrade(self);
        area.set_draw_func(move |a, cr, w, h| {
            let Some(me) = me.upgrade() else { return };
            let g = me.graph.borrow();
            let Some(g) = g.as_ref() else { return };
            let fg = a.color();
            let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
            let others = g.nodes.len().saturating_sub(1).max(1);
            let r = (w.min(h * 2) as f64 / 2.0 - 70.0).max(40.0);
            let mut pos: Vec<(f64, f64, String)> = vec![];
            let mut k = 0;
            for n in &g.nodes {
                if n.distance == 0 {
                    pos.push((cx, cy, n.note.path.clone()));
                } else {
                    let t = k as f64 / others as f64 * std::f64::consts::TAU
                        - std::f64::consts::FRAC_PI_2;
                    // An ellipse: the pane is wider than tall.
                    pos.push((
                        cx + r * t.cos(),
                        cy + (h as f64 / 2.0 - 24.0) * t.sin(),
                        n.note.path.clone(),
                    ));
                    k += 1;
                }
            }
            let at = |p: &str| pos.iter().find(|x| x.2 == p).map(|x| (x.0, x.1));
            cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.25);
            cr.set_line_width(1.2);
            for (a, b) in &g.edges {
                if let (Some(p), Some(q)) = (at(a), at(b)) {
                    cr.move_to(p.0, p.1);
                    cr.line_to(q.0, q.1);
                }
            }
            let _ = cr.stroke();
            cr.select_font_face(
                "Sans",
                gtk::cairo::FontSlant::Normal,
                gtk::cairo::FontWeight::Normal,
            );
            cr.set_font_size(11.0);
            for (i, (n, (x, y, _))) in g.nodes.iter().zip(&pos).enumerate() {
                let (rr, gg, bb) = kind_color(n.note.kind.as_deref());
                cr.set_source_rgb(rr, gg, bb);
                let size = if n.distance == 0 { 8.0 } else { 5.5 };
                cr.arc(*x, *y, size, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                let label: String = if n.note.title.chars().count() > 20 {
                    n.note.title.chars().take(19).collect::<String>() + "…"
                } else {
                    n.note.title.clone()
                };
                cr.set_source_rgba(
                    fg.red() as f64,
                    fg.green() as f64,
                    fg.blue() as f64,
                    if n.distance == 0 { 1.0 } else { 0.8 },
                );
                if let Ok(ext) = cr.text_extents(&label) {
                    let tx =
                        (x - ext.width() / 2.0).clamp(2.0, (w as f64 - ext.width() - 2.0).max(2.0));
                    // Every other label above its dot: neighbours on the ring stay readable.
                    let ty = if i % 2 == 0 {
                        y + size + 13.0
                    } else {
                        y - size - 5.0
                    };
                    cr.move_to(tx, ty);
                    let _ = cr.show_text(&label);
                }
            }
            *me.graph_pos.borrow_mut() = pos;
        });
        let click = gtk::GestureClick::new();
        let me = Rc::downgrade(self);
        click.connect_released(move |_, _, x, y| {
            let Some(me) = me.upgrade() else { return };
            let hit = me
                .graph_pos
                .borrow()
                .iter()
                .map(|(px, py, p)| ((px - x).powi(2) + (py - y).powi(2), p.clone()))
                .filter(|(d, _)| *d < 14.0 * 14.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|x| x.1);
            if let Some(p) = hit {
                if me.current.borrow().as_deref() != Some(p.as_str()) {
                    // Not from inside the draw/gesture handlers of the widget being destroyed.
                    glib::idle_add_local_once(move || me.show(&p));
                }
            }
        });
        area.add_controller(click);
        area.set_cursor_from_name(Some("pointer"));
        area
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
    fn body_hides_markers() {
        let b =
            "<!-- rovibe:scan:begin (x) -->\nModule of [[A]]\n<!-- rovibe:scan:end -->\n\nMine.\n";
        assert_eq!(display_body(b), "Module of [[A]]\n\nMine.");
    }
}
