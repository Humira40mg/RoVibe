//! Command palette (Ctrl+Shift+K): fuzzy list of every action, drawn inside the window
//! (no extra toplevel, so tiling window managers have nothing to place).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

#[derive(Clone)]
pub struct Command {
    pub label: String,
    pub hint: String,
    pub action: String,
    pub target: Option<glib::Variant>,
}

impl Command {
    pub fn new(label: impl Into<String>, hint: impl Into<String>, action: &str) -> Command {
        Command {
            label: label.into(),
            hint: hint.into(),
            action: action.into(),
            target: None,
        }
    }

    pub fn with_target(mut self, v: impl ToVariant) -> Command {
        self.target = Some(v.to_variant());
        self
    }
}

type Provider = Rc<RefCell<Option<Box<dyn Fn() -> Vec<Command>>>>>;

#[derive(Clone)]
pub struct Palette {
    pub root: gtk::Box,
    entry: gtk::SearchEntry,
    list: gtk::ListBox,
    commands: Rc<RefCell<Vec<Command>>>,
    provider: Provider,
    restore_focus: Rc<RefCell<Option<gtk::Widget>>>,
}

/// Every word of the query must appear, in order of appearance not required.
pub fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| text.contains(w))
}

impl Palette {
    pub fn new() -> Palette {
        let entry = gtk::SearchEntry::builder()
            .placeholder_text(tr!("Type a command…"))
            .hexpand(true)
            .build();
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Browse);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .child(&list)
            .build();
        let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
        root.add_css_class("rv-palette");
        root.set_halign(gtk::Align::Center);
        root.set_valign(gtk::Align::Start);
        root.set_width_request(560);
        root.append(&entry);
        root.append(&scroll);
        root.set_visible(false);

        let p = Palette {
            root,
            entry,
            list,
            commands: Rc::default(),
            provider: Rc::default(),
            restore_focus: Rc::default(),
        };

        let me = p.clone();
        p.entry.connect_search_changed(move |_| me.refilter());
        let me = p.clone();
        p.entry.connect_activate(move |_| {
            if let Some(row) = me.list.selected_row().or_else(|| me.first_visible()) {
                me.run(row.index());
            }
        });
        let me = p.clone();
        p.entry.connect_stop_search(move |_| me.hide());
        let me = p.clone();
        p.list
            .connect_row_activated(move |_, row| me.run(row.index()));

        // Up/Down from the entry move the selection.
        let keys = gtk::EventControllerKey::new();
        let me = p.clone();
        keys.connect_key_pressed(move |_, key, _, _| match key {
            gtk::gdk::Key::Down | gtk::gdk::Key::Up => {
                me.move_selection(if key == gtk::gdk::Key::Down { 1 } else { -1 });
                glib::Propagation::Stop
            }
            gtk::gdk::Key::Escape => {
                me.hide();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        p.entry.add_controller(keys);
        p
    }

    /// The palette asks for its commands each time it opens, so they reflect the current state.
    pub fn set_provider(&self, f: impl Fn() -> Vec<Command> + 'static) {
        *self.provider.borrow_mut() = Some(Box::new(f));
    }

    pub fn toggle(&self) {
        if self.root.is_visible() {
            self.hide()
        } else {
            self.show()
        }
    }

    pub fn show(&self) {
        let cmds = self
            .provider
            .borrow()
            .as_ref()
            .map(|f| f())
            .unwrap_or_default();
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        for c in &cmds {
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let l = gtk::Label::new(Some(&c.label));
            l.set_xalign(0.0);
            l.set_hexpand(true);
            let h = gtk::Label::new(Some(&c.hint));
            h.add_css_class("rv-accel");
            b.append(&l);
            b.append(&h);
            self.list.append(&b);
        }
        *self.commands.borrow_mut() = cmds;
        if let Some(root) = self.root.root() {
            *self.restore_focus.borrow_mut() = root.focus();
        }
        self.entry.set_text("");
        self.root.set_visible(true);
        self.refilter();
        self.entry.grab_focus();
    }

    pub fn hide(&self) {
        self.root.set_visible(false);
        if let Some(w) = self.restore_focus.borrow_mut().take() {
            w.grab_focus();
        }
    }

    fn refilter(&self) {
        let q = self.entry.text().to_string();
        let cmds = self.commands.borrow();
        let mut i = 0;
        while let Some(row) = self.list.row_at_index(i) {
            let visible = cmds
                .get(i as usize)
                .map(|c| matches(&q, &c.label))
                .unwrap_or(false);
            row.set_visible(visible);
            i += 1;
        }
        self.list.select_row(self.first_visible().as_ref());
    }

    fn first_visible(&self) -> Option<gtk::ListBoxRow> {
        let mut i = 0;
        while let Some(row) = self.list.row_at_index(i) {
            if row.is_visible() {
                return Some(row);
            }
            i += 1;
        }
        None
    }

    fn move_selection(&self, delta: i32) {
        let mut i = self.list.selected_row().map(|r| r.index()).unwrap_or(-1);
        loop {
            i += delta;
            match self.list.row_at_index(i) {
                Some(r) if r.is_visible() => {
                    self.list.select_row(Some(&r));
                    return;
                }
                Some(_) => continue,
                None => return,
            }
        }
    }

    fn run(&self, index: i32) {
        let cmd = self.commands.borrow().get(index as usize).cloned();
        self.hide();
        if let Some(c) = cmd {
            let _ = self.root.activate_action(&c.action, c.target.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fuzzy_words() {
        assert!(super::matches("new term", "New terminal in Boat Game"));
        assert!(super::matches("boat TERM", "New terminal in Boat Game"));
        assert!(!super::matches("stats", "New terminal"));
        assert!(super::matches("", "anything"));
    }
}
