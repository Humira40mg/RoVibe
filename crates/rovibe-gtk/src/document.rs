//! A Markdown text shown as a document: white A4 pages one under the other, with margins, a title and page
//! numbers, like a PDF in its reader. Used for the reports of the employees' days. The text stays text: it can
//! be selected, and links open.
//!
//! The blocks (markdown.rs) fill a page until the next one no longer fits. A list, a table, a quote or a code
//! block then goes on over the page (a table repeats its header); a heading never stays alone at the bottom.

use std::collections::VecDeque;

use adw::prelude::*;
use gtk::pango;

use crate::markdown::{self, Block};

/// A page, in pixels (the proportions of A4), its margins and the room of the page number.
const PAGE_W: i32 = 744;
const PAGE_H: i32 = 1052;
const MARGIN: i32 = 68;
const FOOT_H: i32 = 20;
const TEXT_W: i32 = PAGE_W - 2 * MARGIN;
const TEXT_H: i32 = PAGE_H - 2 * MARGIN - FOOT_H;

pub struct Head<'a> {
    pub title: &'a str,
    /// Under the title: who, when, on what.
    pub about: &'a str,
    /// At the bottom of each page, beside its number.
    pub foot: &'a str,
}

/// A page being filled: its sheet, and the column of its text.
struct Page {
    sheet: gtk::Box,
    text: gtk::Box,
    foot: gtk::Box,
    /// Headings at the end, with nothing under them yet.
    headings: Vec<Block>,
    empty: bool,
}

impl Page {
    fn new() -> Page {
        let sheet = gtk::Box::new(gtk::Orientation::Vertical, 0);
        sheet.add_css_class("rv-paper");
        sheet.set_size_request(PAGE_W, PAGE_H);
        sheet.set_halign(gtk::Align::Center);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 12);
        // A long line asks for more than the column: the page keeps its width, the line wraps.
        let column = adw::Clamp::builder()
            .maximum_size(TEXT_W)
            .tightening_threshold(TEXT_W)
            .child(&text)
            .margin_top(MARGIN)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .margin_bottom(12)
            .vexpand(true)
            .build();
        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        foot.add_css_class("rv-paper-foot");
        foot.set_margin_start(MARGIN);
        foot.set_margin_end(MARGIN);
        foot.set_margin_bottom(MARGIN / 2 - 6);
        sheet.append(&column);
        sheet.append(&foot);
        Page {
            sheet,
            text,
            foot,
            headings: vec![],
            empty: true,
        }
    }

    /// Whether everything on the page is within its margins.
    fn fits(&self) -> bool {
        let (_, h, ..) = self.text.measure(gtk::Orientation::Vertical, TEXT_W);
        h <= TEXT_H
    }

    /// Adds the block when there is room for it.
    fn add(&mut self, b: &Block) -> bool {
        let w = widget(b);
        self.text.append(&w);
        if self.fits() {
            return true;
        }
        self.text.remove(&w);
        false
    }

    fn pop(&mut self) {
        if let Some(w) = self.text.last_child() {
            self.text.remove(&w);
        }
    }
}

fn widget(b: &Block) -> gtk::Widget {
    if let Block::Heading(level, markup) = b {
        let l = gtk::Label::new(None);
        l.set_markup(markup);
        l.set_wrap(true);
        l.set_wrap_mode(pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_selectable(true);
        l.add_css_class(match level {
            1 => "rv-paper-h1",
            2 => "rv-paper-h2",
            _ => "rv-paper-h3",
        });
        return l.upcast();
    }
    markdown::widget(b)
}

/// The document. `md` is what follows the title.
pub fn view(head: &Head, md: &str) -> gtk::Widget {
    let mut left: VecDeque<Block> = markdown::blocks(md).into();
    let mut pages: Vec<Page> = vec![];
    let mut page = Page::new();
    page.text.append(&title(head));
    while let Some(b) = left.pop_front() {
        let heading = matches!(b, Block::Heading(..));
        if page.add(&b) {
            if heading {
                page.headings.push(b);
            } else {
                page.headings.clear();
                page.empty = false;
            }
            continue;
        }
        // The longest part that fits stays here; the rest goes on over the page.
        let (mut most, mut too_many) = (0, markdown::parts(&b));
        while too_many - most > 1 {
            let n = (most + too_many) / 2;
            if page.add(&markdown::split(&b, n).0) {
                page.pop();
                most = n;
            } else {
                too_many = n;
            }
        }
        if most > 0 {
            let (first, rest) = markdown::split(&b, most);
            page.add(&first);
            left.push_front(rest);
        } else if page.empty {
            // Taller than a page on its own (nothing to cut it at): the page grows.
            page.text.append(&widget(&b));
            page.headings.clear();
            page.empty = false;
            continue;
        } else {
            left.push_front(b);
            for h in std::mem::take(&mut page.headings).into_iter().rev() {
                page.pop();
                left.push_front(h);
            }
        }
        pages.push(std::mem::replace(&mut page, Page::new()));
    }
    pages.push(page);

    let all = gtk::Box::new(gtk::Orientation::Vertical, 22);
    all.add_css_class("rv-desk");
    all.set_margin_top(22);
    all.set_margin_bottom(22);
    let n = pages.len();
    for (i, p) in pages.iter().enumerate() {
        let name = gtk::Label::new(Some(head.foot));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.set_ellipsize(pango::EllipsizeMode::End);
        p.foot.append(&name);
        p.foot
            .append(&gtk::Label::new(Some(&format!("{} / {n}", i + 1))));
        all.append(&p.sheet);
    }
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .child(&all)
        .build()
        .upcast()
}

fn title(head: &Head) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.add_css_class("rv-paper-head");
    for (text, class) in [
        (head.title, "rv-paper-title"),
        (head.about, "rv-paper-about"),
    ] {
        let l = gtk::Label::new(Some(text));
        l.set_wrap(true);
        l.set_wrap_mode(pango::WrapMode::WordChar);
        l.set_xalign(0.0);
        l.set_selectable(true);
        l.add_css_class(class);
        b.append(&l);
    }
    b.upcast()
}
