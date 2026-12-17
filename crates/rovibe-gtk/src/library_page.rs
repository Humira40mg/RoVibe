//! "Library" page: every agent skill as a book on a shelf (library.rs). The bookcase is drawn; a click
//! on a spine opens the book's card: what it is for, where it comes from, what is in it, who borrows it
//! (one switch per employee), and what can be done with it (retouch by an employee, take off the
//! shelves, attic, history). Retouches waiting for the user are listed on top, with their changes.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, pango};
use rovibe_core::config::Environment;
use rovibe_core::games;
use rovibe_core::library::{self, Book, Places, Retouch, Shelf};
use rovibe_core::team::{self, Employee};

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

/// Height of one row of books (a shelf holds as many rows as its books need).
const SHELF_H: f64 = 156.0;
/// Where the books start (the shelf's name is on the left).
const BOOKS_X: f64 = 200.0;
/// Space between two books.
const GAP: f64 = 6.0;

/// A spine as drawn: x, y, width, height, the book's name.
type Spine = (f64, f64, f64, f64, String);

/// One shelf as laid out for a width: where it starts, how tall it is, each book's spot.
struct ShelfPlace {
    shelf: Shelf,
    top: f64,
    height: f64,
    /// Book, x, floor (the plank's top under it).
    books: Vec<(Book, f64, f64)>,
}

pub struct LibraryActions {
    pub toast: Rc<dyn Fn(&str)>,
}

pub struct LibraryPage {
    pub root: gtk::Widget,
    ctx: Shared,
    act: LibraryActions,
    places: Places,
    subtitle: gtk::Label,
    waiting: gtk::Box,
    area: gtk::DrawingArea,
    loads: gtk::FlowBox,
    card: gtk::Box,
    books: RefCell<Vec<Book>>,
    dups: RefCell<Vec<String>>,
    people: RefCell<Vec<Employee>>,
    games: RefCell<Vec<games::Game>>,
    selected: RefCell<Option<String>>,
    /// Spines as drawn: x, y, w, h, book name.
    hits: RefCell<Vec<Spine>>,
    shown: RefCell<String>,
    timer: Cell<bool>,
}

fn rgb(hex: &str) -> (f64, f64, f64) {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
    (
        ((v >> 16) & 255) as f64 / 255.0,
        ((v >> 8) & 255) as f64 / 255.0,
        (v & 255) as f64 / 255.0,
    )
}

fn set(cr: &gtk::cairo::Context, hex: &str, alpha: f64) {
    let (r, g, b) = rgb(hex);
    cr.set_source_rgba(r, g, b, alpha);
}

/// The colour of a spine: one per kind of book, as in the office's palette.
fn spine_color(b: &Book) -> &'static str {
    if b.shelf == Shelf::Proposed {
        return "#fff4d6";
    }
    match b.category {
        "vfx" => "#c8341c",
        "maps" => "#2f7f7a",
        "blender" => "#e8622c",
        "code" | "stats" => "#f2b33d",
        "sound" => "#5d8a8a",
        "image" => "#8f9a45",
        _ => "#b07a45",
    }
}

/// A stable size for each book, so the shelf looks like a shelf.
fn spine_size(name: &str) -> (f64, f64) {
    let h = name
        .bytes()
        .fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    (
        40.0 + (h % 3) as f64 * 4.0,
        112.0 + (h / 3 % 4) as f64 * 5.0,
    )
}

fn shelf_name(s: Shelf) -> String {
    match s {
        Shelf::Rovibe => tr!("RoVibe's books"),
        Shelf::Added => tr!("Added"),
        Shelf::Auto => tr!("Automatic"),
        Shelf::Personal => tr!("Your books"),
        Shelf::Proposed => tr!("Waiting for you"),
        Shelf::Attic => tr!("Attic"),
    }
    .to_string()
}

fn shelf_sub(s: Shelf) -> String {
    match s {
        Shelf::Rovibe => tr!("come with the app, updated with it"),
        Shelf::Added => tr!("from GitHub, a folder or an employee"),
        Shelf::Auto => tr!("put in each game by RoVibe, by its language"),
        Shelf::Personal => tr!("your own skills, in ~/.claude/skills"),
        Shelf::Proposed => tr!("written by your employees"),
        Shelf::Attic => tr!("put away: restore or delete"),
    }
    .to_string()
}

fn cli_name(cli: &str) -> String {
    match cli {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "agy" => "Antigravity".into(),
        other => other.to_string(),
    }
}

fn day(t: i64) -> String {
    let (y, m, d, ..) = rovibe_core::util::civil(t);
    format!("{y:04}-{m:02}-{d:02}")
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_wrap(true);
    l.set_wrap_mode(pango::WrapMode::WordChar);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

fn text_box(min_height: i32, text: &str) -> (gtk::TextView, gtk::Frame) {
    let v = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .accepts_tab(false)
        .build();
    v.buffer().set_text(text);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&v)
        .min_content_height(min_height)
        .build();
    let f = gtk::Frame::builder()
        .child(&crate::dictate::frame(&v, &scroll))
        .build();
    (v, f)
}

fn text_of(v: &gtk::TextView) -> String {
    let b = v.buffer();
    b.text(&b.start_iter(), &b.end_iter(), false)
        .trim()
        .to_string()
}

/// An in-window dialog with a header bar and one main button.
fn frame(title: &str, body: &gtk::Widget, action: &str, width: i32) -> (adw::Dialog, gtk::Button) {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(width)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label(action);
    ok.add_css_class("suggested-action");
    header.pack_end(&ok);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let clamp = adw::Clamp::builder()
        .maximum_size(width)
        .child(body)
        .margin_top(12)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .build();
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&clamp)
            .build(),
    ));
    dialog.set_child(Some(&view));
    (dialog, ok)
}

/// A drop-down of employees (names), returning it and their slugs.
fn people_dropdown(people: &[Employee]) -> (gtk::DropDown, Vec<String>) {
    let names: Vec<String> = people
        .iter()
        .map(|e| format!("{} · {}", e.profile.name, cli_name(&e.profile.cli)))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    (
        gtk::DropDown::from_strings(&refs),
        people.iter().map(|e| e.profile.slug.clone()).collect(),
    )
}

fn games_dropdown(games: &[games::Game]) -> (gtk::DropDown, Vec<String>) {
    let names: Vec<String> = games.iter().map(|g| g.name.clone()).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    (
        gtk::DropDown::from_strings(&refs),
        games.iter().map(|g| g.slug.clone()).collect(),
    )
}

fn field(title: &str, w: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.append(&label(title, &["heading"]));
    b.append(w);
    b
}

impl LibraryPage {
    pub fn new(ctx: Shared, act: LibraryActions) -> Rc<LibraryPage> {
        let places = Places::new(&ctx.borrow().paths);
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 12);
        outer.set_margin_top(16);
        outer.set_margin_bottom(16);
        outer.set_margin_start(16);
        outer.set_margin_end(16);

        // Title row.
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
        titles.append(&label(tr!("The library"), &["title-1"]));
        let subtitle = label("", &["dim-label"]);
        titles.append(&subtitle);
        titles.set_hexpand(true);
        head.append(&titles);
        let write = gtk::Button::with_label(tr!("Write a book with an employee…"));
        write.set_valign(gtk::Align::Center);
        let add = gtk::Button::with_label(tr!("Add a book…"));
        add.add_css_class("suggested-action");
        add.set_valign(gtk::Align::Center);
        head.append(&write);
        head.append(&add);
        outer.append(&head);

        let waiting = gtk::Box::new(gtk::Orientation::Vertical, 6);
        outer.append(&waiting);

        // Bookcase and employees on the left, the book's card on the right.
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 16);
        body.set_vexpand(true);
        let left = gtk::Box::new(gtk::Orientation::Vertical, 12);
        left.set_hexpand(true);
        let area = gtk::DrawingArea::new();
        area.set_content_height(SHELF_H as i32 * 4);
        area.set_content_width(BOOKS_X as i32 + 160);
        area.set_cursor_from_name(Some("pointer"));
        area.set_focusable(true);
        area.update_property(&[gtk::accessible::Property::Label(tr!(
            "Bookcase: click a book to open its card"
        ))]);
        left.append(&area);
        left.append(&label(tr!("Who borrows what"), &["heading"]));
        let loads = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(4)
            .min_children_per_line(1)
            .column_spacing(10)
            .row_spacing(10)
            .homogeneous(true)
            .build();
        left.append(&loads);
        let left_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&left)
            .hexpand(true)
            .vexpand(true)
            .build();
        body.append(&left_scroll);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
        card.set_margin_top(14);
        card.set_margin_bottom(14);
        card.set_margin_start(14);
        card.set_margin_end(14);
        let card_frame = gtk::Frame::builder().child(&card).build();
        card_frame.add_css_class("card");
        let card_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&card_frame)
            .min_content_width(440)
            .hexpand(false)
            .build();
        body.append(&card_scroll);
        outer.append(&body);

        let page = Rc::new(LibraryPage {
            root: outer.upcast(),
            ctx,
            act,
            places,
            subtitle,
            waiting,
            area,
            loads,
            card,
            books: RefCell::default(),
            dups: RefCell::default(),
            people: RefCell::default(),
            games: RefCell::default(),
            selected: RefCell::default(),
            hits: RefCell::default(),
            shown: RefCell::default(),
            timer: Cell::new(false),
        });

        let me = Rc::downgrade(&page);
        page.area.connect_resize(move |a, w, _| {
            if let Some(me) = me.upgrade() {
                let h = me.layout(w as f64).last().map_or(0.0, |s| s.top + s.height) + 14.0;
                if a.content_height() != h as i32 {
                    a.set_content_height(h as i32);
                }
            }
        });
        let me = Rc::downgrade(&page);
        page.area.set_draw_func(move |_, cr, w, h| {
            if let Some(me) = me.upgrade() {
                me.draw(cr, w as f64, h as f64);
            }
        });
        let click = gtk::GestureClick::new();
        let me = Rc::downgrade(&page);
        click.connect_pressed(move |_, _, x, y| {
            let Some(me) = me.upgrade() else { return };
            let hit = me
                .hits
                .borrow()
                .iter()
                .find(|(bx, by, bw, bh, _)| x >= *bx && x <= bx + bw && y >= *by && y <= by + bh)
                .map(|h| h.4.clone());
            if let Some(name) = hit {
                me.select(Some(name));
            }
        });
        page.area.add_controller(click);
        // Left and right arrows walk along the books.
        let keys = gtk::EventControllerKey::new();
        let me = Rc::downgrade(&page);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(me) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let step: i64 = match key {
                gtk::gdk::Key::Right | gtk::gdk::Key::Down => 1,
                gtk::gdk::Key::Left | gtk::gdk::Key::Up => -1,
                _ => return glib::Propagation::Proceed,
            };
            let names: Vec<String> = me.hits.borrow().iter().map(|h| h.4.clone()).collect();
            if names.is_empty() {
                return glib::Propagation::Stop;
            }
            let cur = me
                .selected
                .borrow()
                .as_ref()
                .and_then(|s| names.iter().position(|n| n == s))
                .map_or(0, |i| {
                    (i as i64 + step).rem_euclid(names.len() as i64) as usize
                });
            me.select(Some(names[cur].clone()));
            glib::Propagation::Stop
        });
        page.area.add_controller(keys);

        let me = page.clone();
        add.connect_clicked(move |_| me.add_dialog());
        let me = page.clone();
        write.connect_clicked(move |_| me.write_dialog());
        page.reload(true);
        page
    }

    fn env(&self) -> Option<Environment> {
        self.ctx.borrow().config.default_environment().cloned()
    }

    /// Reads the library again; rebuilds what changed. Called when the page is shown, after each action,
    /// and every few seconds while it is on screen (retouches and reads come from agents).
    pub fn reload(self: &Rc<Self>, force: bool) {
        let env = self.env();
        let (books, people, games) = {
            let c = self.ctx.borrow();
            if let Err(e) = library::ensure(&self.places) {
                (self.act.toast)(&format!("{e:#}"));
            }
            let folders = library::game_folders(&c.db, &c.config);
            (
                library::list(&self.places, &folders),
                env.as_ref()
                    .and_then(|e| team::list(e, false).ok())
                    .unwrap_or_default(),
                games::list(&c.db, env.as_ref().map(|e| e.name.as_str())).unwrap_or_default(),
            )
        };
        let retouches = library::retouches(&self.places);
        let sig = format!(
            "{books:?}|{people:?}|{retouches:?}|{:?}",
            self.selected.borrow()
        );
        if !force && *self.shown.borrow() == sig {
            return;
        }
        *self.shown.borrow_mut() = sig;
        *self.dups.borrow_mut() = library::duplicates(&books);
        let on_shelves = books
            .iter()
            .filter(|b| !matches!(b.shelf, Shelf::Proposed | Shelf::Attic))
            .count();
        let waiting = books.iter().filter(|b| b.shelf == Shelf::Proposed).count() + retouches.len();
        self.subtitle.set_text(&tr!(
            "{n} books on the shelves · {w} waiting for you · lent to every employee unless you take them back",
            n = on_shelves,
            w = waiting
        ));
        if self
            .selected
            .borrow()
            .as_ref()
            .is_some_and(|s| !books.iter().any(|b| &b.name == s))
        {
            *self.selected.borrow_mut() = None;
        }
        if self.selected.borrow().is_none() {
            *self.selected.borrow_mut() = books.first().map(|b| b.name.clone());
        }
        *self.books.borrow_mut() = books;
        *self.people.borrow_mut() = people;
        *self.games.borrow_mut() = games;
        self.build_waiting(&retouches);
        self.build_loads();
        self.build_card();
        self.size_area();
        self.area.queue_draw();
        if !self.timer.replace(true) {
            let me = Rc::downgrade(self);
            glib::timeout_add_seconds_local(5, move || {
                let Some(me) = me.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if me.root.is_mapped() {
                    me.reload(false);
                }
                glib::ControlFlow::Continue
            });
        }
    }

    fn select(self: &Rc<Self>, name: Option<String>) {
        *self.selected.borrow_mut() = name;
        self.build_card();
        self.area.queue_draw();
    }

    /// The shelves in order, each with its books (empty ones left out, but RoVibe's and the user's).
    fn shelves(&self) -> Vec<(Shelf, Vec<Book>)> {
        let books = self.books.borrow();
        [
            Shelf::Rovibe,
            Shelf::Added,
            Shelf::Auto,
            Shelf::Personal,
            Shelf::Proposed,
            Shelf::Attic,
        ]
        .into_iter()
        .map(|s| {
            (
                s,
                books
                    .iter()
                    .filter(|b| b.shelf == s)
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        })
        .filter(|(s, b)| !b.is_empty() || matches!(s, Shelf::Rovibe | Shelf::Personal))
        .collect()
    }

    /// Lays the shelves out for a width: books wrap onto another row of the same shelf.
    fn layout(&self, w: f64) -> Vec<ShelfPlace> {
        let right = (w - 24.0).max(BOOKS_X + 60.0);
        let mut top = 14.0;
        let mut out = vec![];
        for (shelf, books) in self.shelves() {
            let mut rows = 1.0;
            let mut bx = BOOKS_X;
            let mut placed = vec![];
            for b in books {
                let (bw, _) = spine_size(&b.name);
                if bx > BOOKS_X && bx + bw > right {
                    rows += 1.0;
                    bx = BOOKS_X;
                }
                let floor = top + rows * SHELF_H - 18.0;
                placed.push((b, bx, floor));
                bx += bw + GAP;
            }
            out.push(ShelfPlace {
                shelf,
                top,
                height: rows * SHELF_H,
                books: placed,
            });
            top += rows * SHELF_H;
        }
        out
    }

    fn size_area(&self) {
        let w = self.area.width();
        if w > 0 {
            let h = self
                .layout(w as f64)
                .last()
                .map_or(0.0, |s| s.top + s.height)
                + 14.0;
            self.area.set_content_height(h as i32);
        }
    }

    fn draw(&self, cr: &gtk::cairo::Context, w: f64, h: f64) {
        // The bookcase: a wooden frame, a dark back with planks.
        set(cr, "#6f4320", 1.0);
        rounded(cr, 0.0, 0.0, w, h, 20.0);
        let _ = cr.fill();
        set(cr, "#4a2c18", 1.0);
        rounded(cr, 10.0, 10.0, w - 20.0, h - 20.0, 12.0);
        let _ = cr.fill();
        set(cr, "#000000", 0.16);
        let mut x = 30.0;
        while x < w - 12.0 {
            cr.rectangle(x, 10.0, 2.0, h - 20.0);
            x += 24.0;
        }
        let _ = cr.fill();
        let mut hits = vec![];
        let selected = self.selected.borrow().clone();
        let dups = self.dups.borrow().clone();
        let _ = h;
        for place in self.layout(w) {
            let (shelf, books) = (place.shelf, place.books);
            // Planks, one per row.
            let mut r = 1.0;
            while r * SHELF_H <= place.height + 0.5 {
                let floor = place.top + r * SHELF_H - 18.0;
                set(cr, "#5a3418", 1.0);
                cr.rectangle(10.0, floor + 4.0, w - 20.0, 14.0);
                let _ = cr.fill();
                set(cr, "#8b5a2b", 1.0);
                cr.rectangle(10.0, floor, w - 20.0, 13.0);
                let _ = cr.fill();
                r += 1.0;
            }
            let floor = place.top + SHELF_H - 18.0;
            // Its name, by the first row.
            let th = text(
                cr,
                &shelf_name(shelf),
                26.0,
                floor - 84.0,
                160.0,
                "Serif Bold 13",
                "#f3e3c3",
            );
            text(
                cr,
                &shelf_sub(shelf),
                26.0,
                floor - 80.0 + th,
                160.0,
                "Sans 9",
                "#d8b98a",
            );
            if books.is_empty() {
                text(
                    cr,
                    if shelf == Shelf::Personal {
                        tr!("No skill of yours in ~/.claude/skills.")
                    } else {
                        tr!("Empty.")
                    },
                    BOOKS_X,
                    floor - 30.0,
                    400.0,
                    "Sans Italic 10",
                    "#d8b98a",
                );
            }
            for (b, bx, floor) in &books {
                let (b, bx, floor) = (b, *bx, *floor);
                let (bw, bh) = spine_size(&b.name);
                let on = selected.as_deref() == Some(b.name.as_str());
                let by = floor - bh - if on { 10.0 } else { 0.0 };
                let alpha = if b.retired || shelf == Shelf::Attic {
                    0.4
                } else {
                    1.0
                };
                let color = spine_color(b);
                if on {
                    set(cr, "#f2b33d", 1.0);
                    rounded(cr, bx - 5.0, by - 5.0, bw + 10.0, bh + 10.0, 7.0);
                    let _ = cr.fill();
                    set(cr, "#fff4d6", 1.0);
                    rounded(cr, bx - 2.5, by - 2.5, bw + 5.0, bh + 5.0, 6.0);
                    let _ = cr.fill();
                }
                set(cr, color, alpha);
                rounded(cr, bx, by, bw, bh, 4.0);
                let _ = cr.fill();
                if shelf == Shelf::Proposed {
                    set(cr, "#e8622c", 1.0);
                    cr.set_line_width(2.0);
                    cr.set_dash(&[5.0, 4.0], 0.0);
                    rounded(cr, bx + 1.0, by + 1.0, bw - 2.0, bh - 2.0, 4.0);
                    let _ = cr.stroke();
                    cr.set_dash(&[], 0.0);
                }
                // Shade on the right edge, two bands at the top.
                set(cr, "#000000", 0.18 * alpha);
                cr.rectangle(bx + bw - 4.0, by + 2.0, 4.0, bh - 4.0);
                let _ = cr.fill();
                set(cr, "#fff4d6", 0.55 * alpha);
                cr.rectangle(bx, by + 9.0, bw, 4.0);
                cr.rectangle(bx, by + 16.0, bw, 2.0);
                let _ = cr.fill();
                // The name, bottom to top, on two lines at most (it breaks at a dash).
                let ink = if matches!(color, "#f2b33d" | "#fff4d6") {
                    "#3a2416"
                } else {
                    "#fff4d6"
                };
                let bottom = if shelf == Shelf::Auto { 24.0 } else { 8.0 };
                let room = bh - bottom - 24.0;
                let layout = pangocairo::functions::create_layout(cr);
                layout.set_font_description(Some(&pango::FontDescription::from_string(
                    "Sans Bold 8",
                )));
                layout.set_width((room * pango::SCALE as f64) as i32);
                layout.set_height(-2);
                layout.set_wrap(pango::WrapMode::WordChar);
                layout.set_ellipsize(pango::EllipsizeMode::End);
                layout.set_alignment(pango::Alignment::Center);
                layout.set_text(&b.name.replace('-', "-\u{200b}"));
                let (_, th) = layout.pixel_size();
                cr.save().ok();
                cr.translate(bx + (bw - 4.0) / 2.0 - th as f64 / 2.0, by + bh - bottom);
                cr.rotate(-PI / 2.0);
                set(cr, ink, alpha);
                pangocairo::functions::show_layout(cr, &layout);
                cr.restore().ok();
                if shelf == Shelf::Auto {
                    // A padlock: it follows the game.
                    set(cr, "#3a2416", 1.0);
                    let (lx, ly) = (bx + bw / 2.0 - 6.0, by + bh - 16.0);
                    cr.rectangle(lx, ly + 5.0, 12.0, 9.0);
                    let _ = cr.fill();
                    cr.set_line_width(2.2);
                    cr.arc(lx + 6.0, ly + 5.0, 4.0, PI, 0.0);
                    let _ = cr.stroke();
                }
                if b.new_edition || dups.contains(&b.name) {
                    set(cr, "#c8341c", 1.0);
                    cr.arc(bx + bw - 2.0, by + 2.0, 9.0, 0.0, 2.0 * PI);
                    let _ = cr.fill();
                    text(
                        cr,
                        "!",
                        bx + bw - 4.5,
                        by - 6.0,
                        20.0,
                        "Sans Bold 10",
                        "#fff4d6",
                    );
                }
                hits.push((bx, by, bw, bh, b.name.clone()));
            }
        }
        *self.hits.borrow_mut() = hits;
    }

    fn build_waiting(self: &Rc<Self>, retouches: &[Retouch]) {
        while let Some(c) = self.waiting.first_child() {
            self.waiting.remove(&c);
        }
        if retouches.is_empty() {
            return;
        }
        let group = adw::PreferencesGroup::builder()
            .title(tr!("Retouches to read"))
            .description(tr!(
                "An employee changed a copy of the book. Nothing changes for the others until you accept."
            ))
            .build();
        let people = self.people.borrow().clone();
        for r in retouches {
            let who = people
                .iter()
                .find(|e| e.profile.slug == r.employee)
                .map_or(r.employee.clone(), |e| e.profile.name.clone());
            let row = adw::ActionRow::builder()
                .title(tr!("{book}, retouched by {who}", book = r.book, who = who))
                .subtitle(r.ask.lines().next().unwrap_or_default())
                .build();
            let read = gtk::Button::with_label(tr!("Read the changes"));
            read.set_valign(gtk::Align::Center);
            read.add_css_class("suggested-action");
            let (me, r2) = (self.clone(), r.clone());
            read.connect_clicked(move |_| me.review_dialog(&r2));
            row.add_suffix(&read);
            group.add(&row);
        }
        self.waiting.append(&group);
    }

    fn build_loads(&self) {
        while let Some(c) = self.loads.first_child() {
            self.loads.remove(&c);
        }
        let people = self.people.borrow();
        let books = self.books.borrow();
        if people.is_empty() {
            self.loads.append(&label(
                tr!("No employee yet: hire one on the Team page. Every book will be lent to them."),
                &["dim-label"],
            ));
            return;
        }
        for e in people.iter() {
            let n = books
                .iter()
                .filter(|b| b.shelf != Shelf::Auto && library::is_lent(b, &e.profile.books_off))
                .count();
            let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
            b.set_margin_top(10);
            b.set_margin_bottom(10);
            b.set_margin_start(12);
            b.set_margin_end(12);
            let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = label(&e.profile.name, &["heading"]);
            name.set_hexpand(true);
            top.append(&name);
            top.append(&label(&tr!("{n} books", n), &["heading"]));
            b.append(&top);
            b.append(&label(&cli_name(&e.profile.cli), &["dim-label", "caption"]));
            let note = if e.profile.cli == "agy" {
                Some(tr!("Antigravity cannot hide a book: it sees every one.").to_string())
            } else if n > library::MANY_BOOKS {
                Some(tr!("Many books: agents then pick the wrong one more often. Take back those they never read.").to_string())
            } else {
                None
            };
            if let Some(t) = note {
                b.append(&label(&t, &["caption", "warning"]));
            }
            let f = gtk::Frame::builder().child(&b).build();
            f.add_css_class("card");
            self.loads.append(&f);
        }
    }

    fn build_card(self: &Rc<Self>) {
        while let Some(c) = self.card.first_child() {
            self.card.remove(&c);
        }
        let name = self.selected.borrow().clone();
        let Some(b) = name.and_then(|n| self.books.borrow().iter().find(|b| b.name == n).cloned())
        else {
            self.card.append(&label(
                tr!("Click a book to open its card."),
                &["dim-label"],
            ));
            return;
        };
        self.card.append(&label(
            &shelf_name(b.shelf).to_uppercase(),
            &["caption-heading", "dim-label"],
        ));
        self.card.append(&label(&b.name, &["title-2"]));
        if !b.description.is_empty() {
            self.card.append(&label(&b.description, &[]));
        }
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(4)
            .build();
        let mut row = 0;
        let mut info = |k: &str, v: String| {
            let kl = label(k, &["dim-label", "caption-heading"]);
            kl.set_valign(gtk::Align::Start);
            grid.attach(&kl, 0, row, 1, 1);
            let vl = label(&v, &["caption"]);
            vl.set_selectable(true);
            grid.attach(&vl, 1, row, 1, 1);
            row += 1;
        };
        if let Some(s) = &b.source {
            info(tr!("Origin"), s.clone());
        }
        if let Some(by) = &b.by {
            info(tr!("Written by"), by.clone());
        }
        if let Some(l) = &b.license {
            info(tr!("Licence"), l.clone());
        }
        if b.shelf == Shelf::Rovibe {
            info(
                tr!("Edition"),
                if b.retouched {
                    tr!("yours (retouched)").to_string()
                } else {
                    tr!("RoVibe's").to_string()
                },
            );
        }
        if !b.games.is_empty() {
            info(tr!("Games"), b.games.join(", "));
        }
        info(
            tr!("Reads"),
            match (&b.last_read, &b.last_reader) {
                (Some(t), Some(who)) if b.reads > 0 => {
                    tr!(
                        "{n} times · last {d} by {who}",
                        n = b.reads,
                        d = day(*t),
                        who = who
                    )
                }
                _ => tr!("never yet").to_string(),
            },
        );
        self.card.append(&grid);

        // What to know.
        let mut notes: Vec<String> = vec![];
        if self.dups.borrow().contains(&b.name) {
            notes.push(tr!("Two books have this name: agents read only one of them. Rename or put one away.").into());
        }
        if b.new_edition {
            notes.push(tr!("RoVibe ships a new edition of this book. Yours is kept: take RoVibe's if you want it.").into());
        }
        if b.retired {
            notes.push(tr!("Off the shelves: lent to nobody.").into());
        }
        if b.shelf == Shelf::Auto {
            notes.push(tr!("RoVibe puts it in each game by itself: it follows the game, every employee working on it reads it.").into());
        }
        if b.scripts {
            notes.push(tr!("It holds scripts the agent may run.").into());
        }
        for n in notes {
            let l = label(&n, &["caption"]);
            l.add_css_class("warning");
            self.card.append(&l);
        }

        // Who borrows it.
        let people = self.people.borrow().clone();
        if b.lendable() && !people.is_empty() {
            let group = adw::PreferencesGroup::builder()
                .title(tr!("Who borrows it"))
                .build();
            for e in &people {
                let on = library::is_lent(&b, &e.profile.books_off);
                let r = adw::SwitchRow::builder()
                    .title(&e.profile.name)
                    .subtitle(cli_name(&e.profile.cli))
                    .active(on)
                    .sensitive(!b.retired)
                    .build();
                let (me, slug, book) = (self.clone(), e.profile.slug.clone(), b.name.clone());
                r.connect_active_notify(move |r| {
                    let Some(env) = me.env() else { return };
                    let git = me.ctx.borrow().config.memory.git;
                    if let Err(e) = team::lend(&env, &slug, &book, r.is_active(), git) {
                        (me.act.toast)(&format!("{e:#}"));
                    }
                    me.reload(true);
                });
                group.add(&r);
            }
            self.card.append(&group);
        }

        // What is in it.
        if !b.files.is_empty() {
            self.card.append(&label(tr!("In the book"), &["heading"]));
            for f in b.files.iter().take(12) {
                let kind = match f.kind {
                    "rules" => tr!("the rules, read first"),
                    "reference" => tr!("read when needed"),
                    "script" => tr!("a script"),
                    "licence" => tr!("licence"),
                    _ => tr!("file"),
                };
                let l = label(&format!("{} — {kind}", f.path), &["caption", "monospace"]);
                l.set_ellipsize(pango::EllipsizeMode::Middle);
                self.card.append(&l);
            }
            if b.files.len() > 12 {
                self.card.append(&label(
                    &tr!("and {n} more files", n = b.files.len() - 12),
                    &["caption", "dim-label"],
                ));
            }
        }

        // What can be done.
        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(3)
            .column_spacing(6)
            .row_spacing(6)
            .build();
        let add = |text: &str, css: Option<&str>, f: Box<dyn Fn()>| {
            let btn = gtk::Button::with_label(text);
            if let Some(c) = css {
                btn.add_css_class(c);
            }
            btn.connect_clicked(move |_| f());
            actions.append(&btn);
        };
        if b.shelf != Shelf::Auto {
            let f = b.dir.join("SKILL.md");
            let me = self.clone();
            add(
                tr!("Read"),
                None,
                Box::new(move || {
                    let l = gtk::FileLauncher::new(Some(&gio::File::for_path(&f)));
                    let w = me.root.root().and_downcast::<gtk::Window>();
                    let me2 = me.clone();
                    l.launch(w.as_ref(), gio::Cancellable::NONE, move |r| {
                        if let Err(e) = r {
                            (me2.act.toast)(&e.to_string());
                        }
                    });
                }),
            );
        }
        if b.editable() {
            let (me, n) = (self.clone(), b.name.clone());
            add(
                tr!("Give a retouch…"),
                Some("suggested-action"),
                Box::new(move || me.retouch_dialog(&n, "")),
            );
        }
        let lib = self.places.clone();
        let simple = |me: &Rc<Self>, n: &str, f: fn(&Places, &str) -> anyhow::Result<String>| {
            let (me, n, lib) = (me.clone(), n.to_string(), lib.clone());
            Box::new(move || {
                match f(&lib, &n) {
                    Ok(msg) => (me.act.toast)(&msg),
                    Err(e) => (me.act.toast)(&format!("{e:#}")),
                }
                me.reload(true);
            }) as Box<dyn Fn()>
        };
        match b.shelf {
            Shelf::Rovibe | Shelf::Added | Shelf::Personal => {
                if b.retired {
                    add(
                        tr!("Back on the shelves"),
                        None,
                        simple(self, &b.name, |p, n| {
                            library::set_retired(p, &[], n, false)?;
                            Ok(tr!("{n} is back on the shelves", n).to_string())
                        }),
                    );
                } else {
                    add(
                        tr!("Off the shelves"),
                        None,
                        simple(self, &b.name, |p, n| {
                            library::set_retired(p, &[], n, true)?;
                            Ok(tr!("{n} is lent to nobody now", n).to_string())
                        }),
                    );
                }
                if b.shelf != Shelf::Rovibe {
                    add(
                        tr!("Put away in the attic"),
                        Some("destructive-action"),
                        simple(self, &b.name, |p, n| {
                            library::to_attic(p, n)?;
                            Ok(tr!("{n} is in the attic", n).to_string())
                        }),
                    );
                }
                if b.retouched {
                    add(
                        tr!("Take RoVibe's edition"),
                        None,
                        simple(self, &b.name, |p, n| {
                            library::take_new_edition(p, n)?;
                            Ok(tr!(
                                "RoVibe's edition of {n} is back; yours stays in the history",
                                n
                            )
                            .to_string())
                        }),
                    );
                }
                if b.shelf != Shelf::Personal {
                    let (me, n) = (self.clone(), b.name.clone());
                    add(
                        tr!("History"),
                        None,
                        Box::new(move || me.history_dialog(&n)),
                    );
                }
            }
            Shelf::Proposed => {
                add(
                    tr!("Put on the shelves"),
                    Some("suggested-action"),
                    simple(self, &b.name, |p, n| {
                        library::accept_proposal(p, n)?;
                        Ok(tr!("{n} is on the shelves, lent to every employee", n).to_string())
                    }),
                );
                add(
                    tr!("Refuse"),
                    Some("destructive-action"),
                    simple(self, &b.name, |p, n| {
                        library::reject_proposal(p, n)?;
                        Ok(tr!("{n} refused", n).to_string())
                    }),
                );
            }
            Shelf::Attic => {
                add(
                    tr!("Restore"),
                    Some("suggested-action"),
                    simple(self, &b.name, |p, n| {
                        library::restore(p, n)?;
                        Ok(tr!("{n} is back", n).to_string())
                    }),
                );
                let (me, n) = (self.clone(), b.name.clone());
                add(
                    tr!("Delete for good"),
                    Some("destructive-action"),
                    Box::new(move || me.confirm_delete(&n)),
                );
            }
            Shelf::Auto => {}
        }
        self.card.append(&actions);
    }

    fn confirm_delete(self: &Rc<Self>, name: &str) {
        let d = adw::AlertDialog::new(
            Some(&tr!("Delete « {name} » for good?", name)),
            Some(tr!(
                "It leaves the attic and cannot come back from there (a book of the library stays in its history)."
            )),
        );
        d.add_responses(&[("cancel", tr!("Cancel")), ("delete", tr!("Delete"))]);
        d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        let (me, n) = (self.clone(), name.to_string());
        d.connect_response(None, move |_, r| {
            if r != "delete" {
                return;
            }
            match library::delete(&me.places, &n) {
                Ok(()) => (me.act.toast)(&tr!("{n} deleted", n)),
                Err(e) => (me.act.toast)(&format!("{e:#}")),
            }
            me.reload(true);
        });
        d.present(Some(&self.root));
    }

    /// Picks an employee and a game, says what to change; the retouch runs as their mission.
    fn retouch_dialog(self: &Rc<Self>, book: &str, ask: &str) {
        let people = self.people.borrow().clone();
        let games = self.games.borrow().clone();
        if people.is_empty() || games.is_empty() {
            (self.act.toast)(tr!(
                "A retouch is a mission: hire an employee and register a game first."
            ));
            return;
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let (who, slugs) = people_dropdown(&people);
        body.append(&field(tr!("Who?"), &who));
        let (game, game_slugs) = games_dropdown(&games);
        body.append(&field(tr!("In which game does the session run?"), &game));
        let (text, frame_w) = text_box(110, ask);
        body.append(&field(tr!("What should change?"), &frame_w));
        body.append(&label(
            tr!("They work on a copy of the book. Nothing changes for the others until you have read and accepted."),
            &["dim-label", "caption"],
        ));
        let (dialog, ok) = frame(
            &tr!("Give a retouch: {book}", book),
            &body.upcast(),
            tr!("Give the mission"),
            520,
        );
        let (me, d, book) = (self.clone(), dialog.clone(), book.to_string());
        ok.connect_clicked(move |b| {
            let ask = text_of(&text);
            if ask.is_empty() {
                (me.act.toast)(tr!("Say what should change."));
                return;
            }
            let slug = slugs[who.selected() as usize].clone();
            let g = game_slugs[game.selected() as usize].clone();
            b.set_sensitive(false);
            let (me, d) = (me.clone(), d.clone());
            run_rovibe(
                vec![
                    "skills".into(),
                    "retouch".into(),
                    book.clone(),
                    ask,
                    "--employee".into(),
                    slug,
                    "--game".into(),
                    g,
                ],
                move |r| {
                    match r {
                        Ok(v) => (me.act.toast)(&tr!(
                            "Mission given: « {name} » works on a copy",
                            name = v["agent"]["name"].as_str().unwrap_or("")
                        )),
                        Err(e) => (me.act.toast)(&e),
                    }
                    d.close();
                    me.reload(true);
                },
            );
        });
        dialog.present(Some(&self.root));
    }

    fn write_dialog(self: &Rc<Self>) {
        let people = self.people.borrow().clone();
        let games = self.games.borrow().clone();
        if people.is_empty() || games.is_empty() {
            (self.act.toast)(tr!(
                "Writing a book is a mission: hire an employee and register a game first."
            ));
            return;
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let name = gtk::Entry::builder()
            .placeholder_text("checklist-publication")
            .build();
        body.append(&field(
            tr!("The book's name (letters, digits, dashes)"),
            &name,
        ));
        let (need, need_w) = text_box(110, "");
        body.append(&field(tr!("What is it for?"), &need_w));
        let (who, slugs) = people_dropdown(&people);
        body.append(&field(tr!("Who writes it?"), &who));
        let (game, game_slugs) = games_dropdown(&games);
        body.append(&field(tr!("In which game does the session run?"), &game));
        body.append(&label(
            tr!("The book lands on the « Waiting for you » shelf: you read it, then put it on the shelves or refuse it."),
            &["dim-label", "caption"],
        ));
        let (dialog, ok) = frame(
            tr!("Write a book"),
            &body.upcast(),
            tr!("Give the mission"),
            520,
        );
        let (me, d) = (self.clone(), dialog.clone());
        ok.connect_clicked(move |b| {
            let n = name.text().trim().to_lowercase().replace(' ', "-");
            let what = text_of(&need);
            if n.is_empty() || what.is_empty() {
                (me.act.toast)(tr!("Give a name and say what the book is for."));
                return;
            }
            b.set_sensitive(false);
            let (me, d) = (me.clone(), d.clone());
            run_rovibe(
                vec![
                    "skills".into(),
                    "write".into(),
                    n,
                    what,
                    "--employee".into(),
                    slugs[who.selected() as usize].clone(),
                    "--game".into(),
                    game_slugs[game.selected() as usize].clone(),
                ],
                move |r| {
                    match r {
                        Ok(_) => (me.act.toast)(tr!(
                            "Mission given: the book will wait for you on its shelf"
                        )),
                        Err(e) => (me.act.toast)(&e),
                    }
                    d.close();
                    me.reload(true);
                },
            );
        });
        dialog.present(Some(&self.root));
    }

    fn add_dialog(self: &Rc<Self>) {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let src = gtk::Entry::builder()
            .placeholder_text("https://github.com/…")
            .hexpand(true)
            .build();
        let pick = gtk::Button::with_label(tr!("Choose a folder…"));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&src);
        row.append(&pick);
        body.append(&field(tr!("A GitHub repository or a folder"), &row));
        let only = gtk::Entry::builder()
            .placeholder_text("roblox-ui, data-stores")
            .build();
        body.append(&field(
            tr!("Only these skills (names, comma-separated; empty: all)"),
            &only,
        ));
        body.append(&label(
            tr!("Read a book before lending it: a skill can hold scripts the agent runs. Few, targeted books work better than many."),
            &["dim-label", "caption"],
        ));
        let (dialog, ok) = frame(tr!("Add a book"), &body.upcast(), tr!("Add"), 520);
        let (s2, d2) = (src.clone(), dialog.clone());
        pick.connect_clicked(move |_| {
            let fd = gtk::FileDialog::builder()
                .title(tr!("Choose a folder"))
                .modal(true)
                .build();
            let s3 = s2.clone();
            let w = d2.root().and_downcast::<gtk::Window>();
            fd.select_folder(w.as_ref(), gio::Cancellable::NONE, move |r| {
                if let Ok(f) = r {
                    if let Some(p) = f.path() {
                        s3.set_text(&p.to_string_lossy());
                    }
                }
            });
        });
        let (me, d) = (self.clone(), dialog.clone());
        ok.connect_clicked(move |b| {
            let s = src.text().trim().to_string();
            if s.is_empty() {
                (me.act.toast)(tr!("Paste a GitHub link or choose a folder."));
                return;
            }
            let mut args = vec!["skills".into(), "add".into(), s];
            let o = only.text().trim().replace(' ', "");
            if !o.is_empty() {
                args.extend(["--only".into(), o]);
            }
            b.set_sensitive(false);
            let (me, d) = (me.clone(), d.clone());
            run_rovibe(args, move |r| {
                match r {
                    Ok(v) => {
                        let names: Vec<&str> = v
                            .as_array()
                            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                            .unwrap_or_default();
                        (me.act.toast)(&tr!("Added: {names}", names = names.join(", ")));
                        if let Some(n) = names.first() {
                            *me.selected.borrow_mut() = Some(n.to_string());
                        }
                    }
                    Err(e) => (me.act.toast)(&e),
                }
                d.close();
                me.reload(true);
            });
        });
        dialog.present(Some(&self.root));
    }

    /// The retouch's changes (green: added, red: removed), the checks, and the user's answer.
    fn review_dialog(self: &Rc<Self>, r: &Retouch) {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&label(&r.ask, &["dim-label"]));
        let view = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(10)
            .right_margin(10)
            .build();
        let buf = view.buffer();
        let add_tag = |name: &str, bg: &str, fg: Option<&str>| {
            let t = gtk::TextTag::builder()
                .name(name)
                .paragraph_background(bg)
                .build();
            if let Some(fg) = fg {
                t.set_foreground(Some(fg));
            }
            buf.tag_table().add(&t);
        };
        add_tag("add", "rgba(109,138,53,0.30)", None);
        add_tag("del", "rgba(200,52,28,0.28)", None);
        add_tag("head", "rgba(128,128,128,0.15)", None);
        let diff = library::retouch_diff(&self.places, r).unwrap_or_default();
        if diff.is_empty() {
            buf.insert(
                &mut buf.end_iter(),
                tr!("Nothing changed yet: the employee may still be working."),
            );
        }
        for l in &diff {
            let (prefix, tag) = match l.kind {
                '+' => ("+ ", Some("add")),
                '-' => ("- ", Some("del")),
                '@' => ("@@ ", Some("head")),
                _ => ("  ", None),
            };
            let line = format!("{prefix}{}\n", l.text);
            match tag {
                Some(t) => buf.insert_with_tags_by_name(&mut buf.end_iter(), &line, &[t]),
                None => buf.insert(&mut buf.end_iter(), &line),
            }
        }
        let scroll = gtk::ScrolledWindow::builder()
            .child(&view)
            .min_content_height(280)
            .max_content_height(460)
            .propagate_natural_height(true)
            .build();
        body.append(&gtk::Frame::builder().child(&scroll).build());
        let checks = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut ready = true;
        for c in library::check(&r.draft, &r.book) {
            ready &= c.ok;
            let l = label(
                &format!("{} {}", if c.ok { "✓" } else { "✗" }, c.detail),
                &["caption"],
            );
            if !c.ok {
                l.add_css_class("error");
            }
            checks.append(&l);
        }
        body.append(&checks);
        let again = gtk::Button::with_label(tr!("Ask again…"));
        let refuse = gtk::Button::with_label(tr!("Refuse"));
        refuse.add_css_class("destructive-action");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_halign(gtk::Align::End);
        row.append(&refuse);
        row.append(&again);
        body.append(&row);
        let (dialog, ok) = frame(
            &tr!("Retouch of {book}", book = r.book),
            &body.upcast(),
            tr!("Accept the retouch"),
            760,
        );
        ok.set_sensitive(ready && !diff.is_empty());
        let (me, d, id) = (self.clone(), dialog.clone(), r.id.clone());
        ok.connect_clicked(move |_| {
            match library::accept_retouch(&me.places, &id) {
                Ok(_) => (me.act.toast)(tr!(
                    "Retouch accepted: the next sessions read the new version"
                )),
                Err(e) => (me.act.toast)(&format!("{e:#}")),
            }
            d.close();
            me.reload(true);
        });
        let (me, d, id) = (self.clone(), dialog.clone(), r.id.clone());
        refuse.connect_clicked(move |_| {
            if let Err(e) = library::reject_retouch(&me.places, &id) {
                (me.act.toast)(&format!("{e:#}"));
            }
            d.close();
            me.reload(true);
        });
        let (me, d, r2) = (self.clone(), dialog.clone(), r.clone());
        again.connect_clicked(move |_| {
            let _ = library::reject_retouch(&me.places, &r2.id);
            d.close();
            me.reload(true);
            me.retouch_dialog(&r2.book, &r2.ask);
        });
        dialog.present(Some(&self.root));
    }

    fn history_dialog(self: &Rc<Self>, name: &str) {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let changes = library::history(&self.places, name, 30).unwrap_or_default();
        if changes.is_empty() {
            body.append(&label(tr!("No change recorded yet."), &["dim-label"]));
        }
        let (dialog, ok) = frame(
            &tr!("History of {name}", name),
            &body.clone().upcast(),
            tr!("Close"),
            560,
        );
        for c in changes {
            let row = adw::ActionRow::builder()
                .title(&c.message)
                .subtitle(day(c.at))
                .build();
            let undo = gtk::Button::with_label(tr!("Undo"));
            undo.set_valign(gtk::Align::Center);
            let (me, id, d) = (self.clone(), c.id.clone(), dialog.clone());
            undo.connect_clicked(move |_| {
                match library::undo(&me.places, &id) {
                    Ok(msg) => (me.act.toast)(&msg),
                    Err(e) => (me.act.toast)(&format!("{e:#}")),
                }
                d.close();
                me.reload(true);
            });
            row.add_suffix(&undo);
            list.append(&row);
        }
        body.append(&list);
        let d = dialog.clone();
        ok.connect_clicked(move |_| {
            d.close();
        });
        dialog.present(Some(&self.root));
    }
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

#[allow(clippy::too_many_arguments)]
/// Draws wrapped text; returns its height.
fn text(
    cr: &gtk::cairo::Context,
    t: &str,
    x: f64,
    y: f64,
    width: f64,
    font: &str,
    color: &str,
) -> f64 {
    let layout = pangocairo::functions::create_layout(cr);
    layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
    layout.set_width((width * pango::SCALE as f64) as i32);
    layout.set_wrap(pango::WrapMode::WordChar);
    layout.set_text(t);
    set(cr, color, 1.0);
    cr.move_to(x, y);
    pangocairo::functions::show_layout(cr, &layout);
    layout.pixel_size().1 as f64
}
