//! Embedded terminals (VTE) in tabs: shells, and agent sessions (`rovibe agent attach`, which runs
//! `claude attach <id>`). Closing an agent's tab only detaches: the session keeps running.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::{gdk, gio, glib, pango};
use vte::prelude::*;

#[derive(Clone)]
pub struct TabInfo {
    pub terminal: vte::Terminal,
    pub game: Option<String>,
    pub title: String,
    /// The agent whose session this tab shows.
    pub agent: Option<i64>,
}

type Callback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

#[derive(Clone)]
pub struct Terminals {
    pub notebook: gtk::Notebook,
    tabs: Rc<RefCell<Vec<TabInfo>>>,
    on_change: Callback,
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
        let t = Terminals {
            notebook,
            tabs: Rc::default(),
            on_change: Rc::default(),
        };
        let me = t.clone();
        t.notebook.connect_page_removed(move |_, child, _| {
            me.tabs
                .borrow_mut()
                .retain(|i| i.terminal.upcast_ref::<gtk::Widget>() != child);
            me.changed();
        });
        let me = t.clone();
        t.notebook.connect_switch_page(move |_, _, _| me.changed());
        t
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
        let page = self.notebook.current_page()?;
        self.notebook
            .nth_page(Some(page))?
            .downcast::<vte::Terminal>()
            .ok()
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
        tab.append(&label);
        tab.append(&close);

        let me = self.clone();
        let t2 = term.clone();
        close.connect_clicked(move |_| me.close(&t2));

        // Window title set by the program (OSC 0/2) becomes the tab title (agent tabs keep their name).
        let me = self.clone();
        let l2 = label.clone();
        term.connect_window_title_changed(move |t| {
            if agent.is_some() {
                return;
            }
            if let Some(title) = t.window_title().filter(|s| !s.is_empty()) {
                l2.set_text(&title);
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
            game,
            title: title.to_string(),
            agent,
        });
        let n = self.notebook.append_page(&term, Some(&tab));
        self.notebook.set_tab_reorderable(&term, true);
        self.notebook.set_current_page(Some(n));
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
        if let Some(n) = self.notebook.page_num(term) {
            self.notebook.remove_page(Some(n));
        }
        if let Some(t) = self.current() {
            t.grab_focus();
        }
    }

    pub fn close_current(&self) {
        if let Some(t) = self.current() {
            self.close(&t);
        }
    }

    pub fn select(&self, index: usize) {
        if index < self.notebook.n_pages() as usize {
            self.notebook.set_current_page(Some(index as u32));
            if let Some(t) = self.current() {
                t.grab_focus();
            }
        }
    }

    pub fn select_terminal(&self, term: &vte::Terminal) {
        if let Some(n) = self.notebook.page_num(term) {
            self.select(n as usize);
        }
    }

    pub fn cycle(&self, delta: i32) {
        let n = self.notebook.n_pages() as i32;
        if n == 0 {
            return;
        }
        let cur = self.notebook.current_page().unwrap_or(0) as i32;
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
