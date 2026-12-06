//! Embedded terminals (VTE) in tabs: shells, and agent sessions (`rovibe agent attach`, which runs
//! `claude attach <id>`). Closing an agent's tab only detaches: the session keeps running.
//!
//! Two layouts: tabs (one terminal shown), or tiles (every open terminal side by side, Ctrl+Shift+G).
//! Each terminal lives in a pane (a title bar, shown in tiles, and the terminal) that moves between the
//! two. Tiles are nested `gtk::Paned`s, so dragging between two tiles resizes them; their arrangement
//! is `[agents] tile_layout` (a balanced grid by default). Panes of a game wear its colour.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::{gdk, gio, glib, pango};
use vte::prelude::*;

#[derive(Clone)]
pub struct TabInfo {
    pub terminal: vte::Terminal,
    /// The terminal with its title bar: the notebook page, or a tile.
    pane: gtk::Box,
    /// The notebook tab (title, close button).
    tab: gtk::Box,
    /// The pane's title bar (tiles only).
    bar: gtk::Box,
    pub game: Option<String>,
    pub title: String,
    /// The agent whose session this tab shows.
    pub agent: Option<i64>,
}

type Callback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

#[derive(Clone)]
pub struct Terminals {
    /// What the window shows: the notebook or the tiles.
    pub root: gtk::Stack,
    notebook: gtk::Notebook,
    /// Holds the tree of `Paned`s of the tiles.
    tiles: gtk::Box,
    /// `grid`, `columns` or `rows`.
    layout: Rc<RefCell<String>>,
    /// Game colours (`.rv-g-<slug>` classes), rebuilt when games change.
    colors: gtk::CssProvider,
    tabs: Rc<RefCell<Vec<TabInfo>>>,
    on_change: Callback,
    tiled: Rc<Cell<bool>>,
    /// Panes are being moved between the notebook and the grid: page removals are not closes.
    moving: Rc<Cell<bool>>,
    /// The terminal that last had the focus (the current one in tiles).
    focused: Rc<RefCell<Option<vte::Terminal>>>,
}

/// The tiles of each column, by index, for `n` tiles.
///
/// `grid`: as many columns as the square root (rounded up), tiles dealt in turn, so 2 tiles are two
/// columns, a third splits the left column, a fourth makes four corners, and so on. `columns`: one each.
/// `rows`: one column.
fn tile_columns(n: usize, layout: &str) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![];
    }
    let cols = match layout {
        "columns" => n,
        "rows" => 1,
        _ => (n as f64).sqrt().ceil() as usize,
    };
    let mut out = vec![vec![]; cols];
    for i in 0..n {
        out[i % cols].push(i);
    }
    out
}

/// CSS class of a game's colour.
pub fn game_class(slug: &str) -> String {
    let s: String = slug
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("rv-g-{s}")
}

/// `widgets` one after the other in nested `Paned`s, each first sized to an equal share; dragging a
/// handle resizes the two sides, and the shares follow when the window is resized.
fn chain(orientation: gtk::Orientation, mut widgets: Vec<gtk::Widget>) -> Option<gtk::Widget> {
    let first = if widgets.is_empty() {
        return None;
    } else {
        widgets.remove(0)
    };
    if widgets.is_empty() {
        return Some(first);
    }
    let share = 1.0 / (widgets.len() + 1) as f64;
    let rest = chain(orientation, widgets)?;
    let p = gtk::Paned::builder()
        .orientation(orientation)
        .start_child(&first)
        .end_child(&rest)
        .resize_start_child(true)
        .resize_end_child(true)
        // Shrinkable, so `max-position` is the whole length and shares are exact.
        .shrink_start_child(true)
        .shrink_end_child(true)
        .wide_handle(true)
        .build();
    p.add_css_class("rv-tile-split");
    // `ratio`: the start side's share. Applied whenever the space changes (`max-position`); only a move
    // at the same size (a drag) changes it, not GTK's own moves while resizing.
    let ratio = Rc::new(Cell::new(share));
    let sized = Rc::new(Cell::new(0));
    let setting = Rc::new(Cell::new(false));
    let (r, sz, st) = (ratio.clone(), sized.clone(), setting.clone());
    p.connect_max_position_notify(move |p| {
        let max = p.max_position();
        if max <= 0 {
            return;
        }
        sz.set(max);
        st.set(true);
        p.set_position((r.get() * max as f64).round() as i32);
        st.set(false);
    });
    p.connect_position_notify(move |p| {
        let max = p.max_position();
        if setting.get() || max <= 0 || max != sized.get() {
            return;
        }
        ratio.set((p.position() as f64 / max as f64).clamp(0.05, 0.95));
    });
    Some(p.upcast())
}

/// Empties a tree of `Paned`s so its panes can be put elsewhere.
fn dismantle(w: &gtk::Widget) {
    if let Some(p) = w.downcast_ref::<gtk::Paned>() {
        let (a, b) = (p.start_child(), p.end_child());
        p.set_start_child(gtk::Widget::NONE);
        p.set_end_child(gtk::Widget::NONE);
        for c in [a, b].into_iter().flatten() {
            dismantle(&c);
        }
    }
}

// Dark palette (Tango-like, tuned for contrast on #1e1e1e).
const PALETTE: [&str; 16] = [
    "#241f31", "#c01c28", "#2ec27e", "#f5c211", "#1e78e4", "#9841bb", "#0ab9dc", "#c0bfbc",
    "#5e5c64", "#ed333b", "#57e389", "#f8e45c", "#51a1ff", "#c061cb", "#4fd2fd", "#f6f5f4",
];

fn rgba(s: &str) -> gdk::RGBA {
    gdk::RGBA::parse(s).unwrap_or(gdk::RGBA::BLACK)
}

impl Terminals {
    pub fn new() -> Terminals {
        let notebook = gtk::Notebook::builder()
            .scrollable(true)
            .show_border(false)
            .vexpand(true)
            .hexpand(true)
            .build();
        let tiles_box = gtk::Box::builder().vexpand(true).hexpand(true).build();
        tiles_box.add_css_class("rv-tiles");
        let colors = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &colors,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }
        // Also at the end of the tab bar, where the sessions are.
        let tiles = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("view-grid-symbolic")
                    .label("Side by side")
                    .build(),
            )
            .action_name("app.tile")
            .tooltip_text("Show every open session side by side (Ctrl+Shift+G)")
            .build();
        tiles.add_css_class("flat");
        notebook.set_action_widget(&tiles, gtk::PackType::End);
        let root = gtk::Stack::new();
        root.add_named(&notebook, Some("tabs"));
        root.add_named(&tiles_box, Some("tiles"));
        let t = Terminals {
            root,
            notebook,
            tiles: tiles_box,
            layout: Rc::new(RefCell::new("grid".into())),
            colors,
            tabs: Rc::default(),
            on_change: Rc::default(),
            tiled: Rc::default(),
            moving: Rc::default(),
            focused: Rc::default(),
        };
        let me = t.clone();
        t.notebook.connect_page_removed(move |_, child, _| {
            if me.moving.get() {
                return;
            }
            me.tabs
                .borrow_mut()
                .retain(|i| i.pane.upcast_ref::<gtk::Widget>() != child);
            me.changed();
        });
        let me = t.clone();
        t.notebook.connect_switch_page(move |_, _, _| me.changed());
        t
    }

    pub fn is_tiled(&self) -> bool {
        self.tiled.get()
    }

    /// Switches between tabs and tiles; the current terminal keeps the focus.
    pub fn set_tiled(&self, on: bool) {
        if on == self.tiled.get() {
            return;
        }
        let current = self.current();
        self.moving.set(true);
        if on {
            // Tiles follow the tabs' order (which the user may have changed by dragging).
            let order: Vec<gtk::Widget> = (0..self.notebook.n_pages())
                .filter_map(|i| self.notebook.nth_page(Some(i)))
                .collect();
            self.tabs.borrow_mut().sort_by_key(|t| {
                order
                    .iter()
                    .position(|w| w == t.pane.upcast_ref::<gtk::Widget>())
                    .unwrap_or(usize::MAX)
            });
            while self.notebook.n_pages() > 0 {
                self.notebook.remove_page(Some(0));
            }
            self.tiled.set(true);
            self.layout_tiles();
            self.root.set_visible_child_name("tiles");
        } else {
            self.tiled.set(false);
            self.clear_tiles();
            for t in self.tabs.borrow().iter() {
                t.bar.set_visible(false);
                t.pane.remove_css_class("rv-pane-focused");
                self.notebook.append_page(&t.pane, Some(&t.tab));
                self.notebook.set_tab_reorderable(&t.pane, true);
            }
            self.root.set_visible_child_name("tabs");
        }
        self.moving.set(false);
        if let Some(t) = current {
            self.select_terminal(&t);
        }
        self.changed();
    }

    fn clear_tiles(&self) {
        while let Some(c) = self.tiles.first_child() {
            dismantle(&c);
            self.tiles.remove(&c);
        }
    }

    /// Lays every pane out again (after a pane came or went, or the layout changed): equal shares.
    fn layout_tiles(&self) {
        self.clear_tiles();
        let tabs = self.tabs.borrow();
        for t in tabs.iter() {
            t.bar.set_visible(true);
        }
        let columns: Vec<gtk::Widget> = tile_columns(tabs.len(), &self.layout.borrow())
            .into_iter()
            .filter_map(|col| {
                chain(
                    gtk::Orientation::Vertical,
                    col.iter().map(|&i| tabs[i].pane.clone().upcast()).collect(),
                )
            })
            .collect();
        if let Some(root) = chain(gtk::Orientation::Horizontal, columns) {
            root.set_hexpand(true);
            root.set_vexpand(true);
            self.tiles.append(&root);
        }
    }

    /// `grid`, `columns` or `rows` (see `tile_columns`).
    pub fn set_layout(&self, layout: &str) {
        if *self.layout.borrow() == layout {
            return;
        }
        *self.layout.borrow_mut() = layout.to_string();
        if self.tiled.get() {
            let current = self.current();
            self.layout_tiles();
            if let Some(t) = current {
                t.grab_focus();
            }
        }
    }

    /// Colours of the games (slug, `#rrggbb`): the border and title bar of their tiles, a dot on their tabs.
    pub fn set_game_colors(&self, colors: &[(String, String)]) {
        let mut css = String::new();
        for (slug, c) in colors {
            let k = game_class(slug);
            css.push_str(&format!(
                ".rv-pane.{k} {{ border: 2px solid alpha({c}, 0.6); }}\n\
                 .rv-pane.{k} > .rv-pane-bar {{ background: alpha({c}, 0.22); }}\n\
                 .rv-pane.{k}.rv-pane-focused {{ border-color: {c}; }}\n\
                 .rv-pane.{k}.rv-pane-focused > .rv-pane-bar {{ background: alpha({c}, 0.55); }}\n\
                 .rv-dot.{k} {{ color: {c}; }}\n\
                 .rv-gbar.{k} {{ background: {c}; }}\n"
            ));
        }
        self.colors.load_from_string(&css);
    }

    fn mark_focused(&self, term: &vte::Terminal) {
        *self.focused.borrow_mut() = Some(term.clone());
        for t in self.tabs.borrow().iter() {
            if &t.terminal == term {
                t.pane.add_css_class("rv-pane-focused");
            } else {
                t.pane.remove_css_class("rv-pane-focused");
            }
        }
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        *self.on_change.borrow_mut() = Some(Box::new(f));
    }

    fn changed(&self) {
        if let Some(f) = self.on_change.borrow().as_ref() {
            f();
        }
    }

    pub fn tabs(&self) -> Vec<TabInfo> {
        self.tabs.borrow().clone()
    }

    pub fn count(&self) -> usize {
        self.tabs.borrow().len()
    }

    pub fn current(&self) -> Option<vte::Terminal> {
        if self.tiled.get() {
            let tabs = self.tabs.borrow();
            let f = self.focused.borrow().clone();
            return f
                .filter(|f| tabs.iter().any(|t| &t.terminal == f))
                .or_else(|| tabs.first().map(|t| t.terminal.clone()));
        }
        let page = self.notebook.current_page()?;
        let pane = self.notebook.nth_page(Some(page))?;
        self.tabs
            .borrow()
            .iter()
            .find(|t| t.pane.upcast_ref::<gtk::Widget>() == &pane)
            .map(|t| t.terminal.clone())
    }

    /// Opens a terminal running `argv` (the user's shell by default) in `cwd`.
    pub fn open(
        &self,
        title: &str,
        cwd: &std::path::Path,
        argv: Option<Vec<String>>,
        game: Option<String>,
        agent: Option<i64>,
    ) {
        let term = vte::Terminal::new();
        term.set_scrollback_lines(10_000);
        term.set_font(Some(&pango::FontDescription::from_string("Monospace 11")));
        term.set_colors(
            Some(&rgba("#deddda")),
            Some(&rgba("#1e1e1e")),
            &PALETTE.map(rgba).iter().collect::<Vec<_>>(),
        );
        term.set_mouse_autohide(true);
        term.set_hexpand(true);
        term.set_vexpand(true);

        let label = gtk::Label::new(Some(title));
        label.set_width_chars(12);
        label.set_max_width_chars(28);
        label.set_ellipsize(pango::EllipsizeMode::End);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("flat");
        close.add_css_class("rv-tab-close");
        close.set_tooltip_text(Some("Close (Ctrl+Shift+W)"));
        let tab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if let Some(g) = &game {
            let dot = gtk::Label::new(Some("●"));
            dot.add_css_class("rv-dot");
            dot.add_css_class(&game_class(g));
            dot.set_tooltip_text(Some(g));
            tab.append(&dot);
        }
        tab.append(&label);
        tab.append(&close);

        let me = self.clone();
        let t2 = term.clone();
        close.connect_clicked(move |_| me.close(&t2));

        // The pane: a title bar (shown in tiles) above the terminal.
        let bar_label = gtk::Label::new(Some(title));
        bar_label.set_xalign(0.0);
        bar_label.set_hexpand(true);
        bar_label.set_ellipsize(pango::EllipsizeMode::End);
        let bar_close = gtk::Button::from_icon_name("window-close-symbolic");
        bar_close.add_css_class("flat");
        bar_close.add_css_class("rv-tab-close");
        bar_close.set_tooltip_text(Some("Close (Ctrl+Shift+W)"));
        let me = self.clone();
        let t2 = term.clone();
        bar_close.connect_clicked(move |_| me.close(&t2));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.add_css_class("rv-pane-bar");
        bar.append(&bar_label);
        bar.append(&bar_close);
        bar.set_visible(false);
        let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pane.add_css_class("rv-pane");
        if let Some(g) = &game {
            pane.add_css_class(&game_class(g));
        }
        pane.append(&bar);
        pane.append(&term);
        // Clicking a tile's title bar focuses its terminal.
        let click = gtk::GestureClick::new();
        let t2 = term.clone();
        click.connect_pressed(move |_, _, _, _| {
            t2.grab_focus();
        });
        bar.add_controller(click);
        let focus = gtk::EventControllerFocus::new();
        let me = self.clone();
        let t2 = term.clone();
        focus.connect_enter(move |_| me.mark_focused(&t2));
        term.add_controller(focus);

        // Window title set by the program (OSC 0/2) becomes the tab title (agent tabs keep their name).
        let me = self.clone();
        let (l2, l3) = (label.clone(), bar_label.clone());
        term.connect_window_title_changed(move |t| {
            if agent.is_some() {
                return;
            }
            if let Some(title) = t.window_title().filter(|s| !s.is_empty()) {
                l2.set_text(&title);
                l3.set_text(&title);
                if let Some(i) = me.tabs.borrow_mut().iter_mut().find(|i| &i.terminal == t) {
                    i.title = title.to_string();
                }
                me.changed();
            }
        });
        // When the program exits, close its tab.
        let me = self.clone();
        term.connect_child_exited(move |t, _status| me.close(t));

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let argv = argv.unwrap_or_else(|| vec![shell]);
        let argv_ref: Vec<&str> = argv.iter().map(String::as_str).collect();
        let dir = cwd.to_string_lossy().to_string();
        let t3 = term.clone();
        term.spawn_async(
            vte::PtyFlags::DEFAULT,
            Some(&dir),
            &argv_ref,
            &["TERM_PROGRAM=RoVibe"],
            glib::SpawnFlags::SEARCH_PATH,
            || {},
            -1,
            gio::Cancellable::NONE,
            move |res| {
                if let Err(e) = res {
                    t3.feed(format!("\r\nRoVibe: cannot start the program: {e}\r\n").as_bytes());
                }
            },
        );

        self.tabs.borrow_mut().push(TabInfo {
            terminal: term.clone(),
            pane: pane.clone(),
            tab: tab.clone(),
            bar,
            game,
            title: title.to_string(),
            agent,
        });
        if self.tiled.get() {
            self.layout_tiles();
        } else {
            let n = self.notebook.append_page(&pane, Some(&tab));
            self.notebook.set_tab_reorderable(&pane, true);
            self.notebook.set_current_page(Some(n));
        }
        term.grab_focus();
        self.changed();
    }

    /// The tab showing an agent's session, if one is open.
    pub fn of_agent(&self, id: i64) -> Option<vte::Terminal> {
        self.tabs
            .borrow()
            .iter()
            .find(|t| t.agent == Some(id))
            .map(|t| t.terminal.clone())
    }

    pub fn close(&self, term: &vte::Terminal) {
        let pane = self
            .tabs
            .borrow()
            .iter()
            .find(|t| &t.terminal == term)
            .map(|t| t.pane.clone());
        let Some(pane) = pane else { return };
        if self.tiled.get() {
            let idx = self.index_of(term).unwrap_or(0);
            self.tabs.borrow_mut().retain(|t| &t.terminal != term);
            self.layout_tiles();
            // Focus the neighbour; back to tabs when one terminal is left is not needed: a single
            // tile fills the area.
            let next = {
                let tabs = self.tabs.borrow();
                tabs.get(idx.min(tabs.len().saturating_sub(1)))
                    .map(|t| t.terminal.clone())
            };
            if let Some(t) = next {
                t.grab_focus();
            }
            self.changed();
            return;
        }
        if let Some(n) = self.notebook.page_num(&pane) {
            self.notebook.remove_page(Some(n));
        }
        if let Some(t) = self.current() {
            t.grab_focus();
        }
    }

    fn index_of(&self, term: &vte::Terminal) -> Option<usize> {
        self.tabs.borrow().iter().position(|t| &t.terminal == term)
    }

    pub fn close_current(&self) {
        if let Some(t) = self.current() {
            self.close(&t);
        }
    }

    /// The `index`th terminal (tab order, or tile order).
    pub fn select(&self, index: usize) {
        if self.tiled.get() {
            let t = self.tabs.borrow().get(index).map(|t| t.terminal.clone());
            if let Some(t) = t {
                t.grab_focus();
            }
            return;
        }
        if index < self.notebook.n_pages() as usize {
            self.notebook.set_current_page(Some(index as u32));
            if let Some(t) = self.current() {
                t.grab_focus();
            }
        }
    }

    pub fn select_terminal(&self, term: &vte::Terminal) {
        if self.tiled.get() {
            term.grab_focus();
            return;
        }
        let pane = self
            .tabs
            .borrow()
            .iter()
            .find(|t| &t.terminal == term)
            .map(|t| t.pane.clone());
        if let Some(n) = pane.and_then(|p| self.notebook.page_num(&p)) {
            self.select(n as usize);
        }
    }

    /// Index of the current terminal in the tabs (or tiles) order.
    pub fn current_index(&self) -> Option<usize> {
        if self.tiled.get() {
            return self.current().and_then(|t| self.index_of(&t));
        }
        self.notebook.current_page().map(|p| p as usize)
    }

    pub fn cycle(&self, delta: i32) {
        let n = self.count() as i32;
        if n == 0 {
            return;
        }
        let cur = self.current_index().unwrap_or(0) as i32;
        self.select(((cur + delta).rem_euclid(n)) as usize);
    }

    pub fn copy(&self) {
        if let Some(t) = self.current() {
            t.copy_clipboard_format(vte::Format::Text);
        }
    }

    pub fn paste(&self) {
        if let Some(t) = self.current() {
            t.paste_clipboard();
        }
    }

    /// Font zoom for every terminal.
    pub fn zoom(&self, factor: f64) {
        for i in self.tabs.borrow().iter() {
            let s = if factor == 0.0 {
                1.0
            } else {
                (i.terminal.font_scale() * factor).clamp(0.5, 3.0)
            };
            i.terminal.set_font_scale(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_layout() {
        let g = |n| tile_columns(n, "grid");
        assert_eq!(g(1), vec![vec![0]]);
        assert_eq!(g(2), vec![vec![0], vec![1]]);
        // A third splits the left column; the right one stays whole.
        assert_eq!(g(3), vec![vec![0, 2], vec![1]]);
        assert_eq!(g(4), vec![vec![0, 2], vec![1, 3]]);
        assert_eq!(g(5), vec![vec![0, 3], vec![1, 4], vec![2]]);
        assert_eq!(g(7).iter().map(Vec::len).collect::<Vec<_>>(), [3, 2, 2]);
        assert_eq!(tile_columns(3, "columns").len(), 3);
        assert_eq!(tile_columns(3, "rows"), vec![vec![0, 1, 2]]);
        assert_eq!(game_class("boat race_2"), "rv-g-boat-race-2");
    }
}
