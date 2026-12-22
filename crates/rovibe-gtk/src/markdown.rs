//! Markdown shown with real widgets, for the messages of the chat: tables, code blocks, nested lists, quotes,
//! headings, links. What is written is parsed into [`Block`]s (tested without a display), then each block
//! gets its widget.
//!
//! Line breaks are kept as written (people write to an employee line by line), and HTML is shown as text:
//! nothing of a message disappears.

use std::path::Path;

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use pulldown_cmark::{
    Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeStream,
};

/// Widest a line of text gets, in characters; and a table's cell, before it wraps.
const LINE_CHARS: i32 = 80;
const CELL_CHARS: i32 = 48;
/// A column never gets narrower than its longest word, up to this many characters.
const WORD_CHARS: usize = 16;

#[derive(Debug, PartialEq)]
enum Block {
    /// Pango markup: paragraphs and headings in a row (one label, so that they are selected together).
    Text(String),
    Code {
        lang: String,
        text: String,
    },
    /// The first row is the header.
    Table {
        align: Vec<Alignment>,
        rows: Vec<Vec<String>>,
    },
    List(Vec<Item>),
    Quote(Vec<Block>),
    Rule,
}

#[derive(Debug, PartialEq)]
struct Item {
    marker: String,
    blocks: Vec<Block>,
}

fn esc(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}

fn is_web(url: &str) -> bool {
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| url.starts_with(p))
}

/// Where a link leads: the web, or a file of this computer (agents link files as `/path/file.luau:12`).
/// None for the rest (a path inside the game's folder): only its words are shown.
fn href(url: &str) -> Option<String> {
    // `note:` leads to a note of the memory (memory_page.rs writes and follows those).
    if is_web(url) || url.starts_with("note:") {
        return Some(url.to_string());
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    let path = path.split('#').next().unwrap_or(path);
    // `:line`, or `:line:column`.
    let path = (0..2).fold(path, |p, _| {
        p.trim_end_matches(|c: char| c.is_ascii_digit())
            .strip_suffix(':')
            .unwrap_or(p)
    });
    let p = Path::new(path);
    (p.is_absolute() && p.exists()).then(|| gio::File::for_path(p).uri().to_string())
}

/// Escaped text whose web addresses are links.
fn linkify(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = [rest.find("https://"), rest.find("http://")]
        .into_iter()
        .flatten()
        .min()
    {
        out.push_str(&esc(&rest[..i]));
        let tail = &rest[i..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '«' | '»'))
            .unwrap_or(tail.len());
        let mut url = &tail[..end];
        // The punctuation of the sentence is not part of the address; a closing bracket is when it was
        // opened inside.
        while let Some(c) = url.chars().next_back() {
            let sentence = matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '…')
                || (c == ')' && url.matches(')').count() > url.matches('(').count());
            if !sentence {
                break;
            }
            url = &url[..url.len() - c.len_utf8()];
        }
        if url.ends_with("://") {
            out.push_str(&esc(url));
        } else {
            out.push_str(&format!("<a href=\"{0}\">{0}</a>", esc(url)));
        }
        rest = &tail[url.len()..];
    }
    out.push_str(&esc(rest));
    out
}

struct Reader<'a, I: Iterator<Item = Event<'a>>> {
    events: I,
    /// The checkbox of the list item being read.
    task: Option<bool>,
}

impl<'a, I: Iterator<Item = Event<'a>>> Reader<'a, I> {
    /// The blocks up to the end of the one being read (or of the message).
    fn blocks(&mut self) -> Vec<Block> {
        let mut out = vec![];
        // Inline content met directly (a tight list item has no paragraph).
        let mut loose = Inline::default();
        while let Some(ev) = self.events.next() {
            match ev {
                Event::Start(Tag::Paragraph | Tag::HtmlBlock) => {
                    loose.flush(&mut out);
                    let t = self.inline();
                    add_text(&mut out, t);
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    loose.flush(&mut out);
                    let size = match level as usize {
                        1 => "x-large",
                        2 => "large",
                        _ => "medium",
                    };
                    let t = self.inline();
                    if !t.is_empty() {
                        add_text(
                            &mut out,
                            format!("<span weight=\"bold\" size=\"{size}\">{t}</span>"),
                        );
                    }
                }
                Event::Start(Tag::CodeBlock(kind)) => {
                    loose.flush(&mut out);
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info
                            .split([' ', ',', '{'])
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    let mut text = String::new();
                    for ev in self.events.by_ref() {
                        match ev {
                            Event::End(_) => break,
                            Event::Text(t) => text.push_str(&t),
                            _ => {}
                        }
                    }
                    out.push(Block::Code {
                        lang,
                        text: text.trim_end_matches('\n').to_string(),
                    });
                }
                Event::Start(Tag::List(first)) => {
                    loose.flush(&mut out);
                    out.push(Block::List(self.items(first)));
                }
                Event::Start(Tag::BlockQuote(_)) => {
                    loose.flush(&mut out);
                    out.push(Block::Quote(self.blocks()));
                }
                Event::Start(Tag::Table(align)) => {
                    loose.flush(&mut out);
                    let rows = self.rows();
                    out.push(Block::Table { align, rows });
                }
                Event::Rule => {
                    loose.flush(&mut out);
                    out.push(Block::Rule);
                }
                Event::TaskListMarker(done) => self.task = Some(done),
                Event::End(end) if !is_inline(&end) => break,
                ev => loose.push(ev),
            }
        }
        loose.flush(&mut out);
        out
    }

    /// The markup up to the end of the paragraph, heading or cell being read.
    fn inline(&mut self) -> String {
        let mut t = Inline::default();
        for ev in self.events.by_ref() {
            match ev {
                Event::TaskListMarker(done) => self.task = Some(done),
                Event::End(end) if !is_inline(&end) => break,
                ev => t.push(ev),
            }
        }
        t.take()
    }

    fn items(&mut self, first: Option<u64>) -> Vec<Item> {
        let mut items = vec![];
        while let Some(Event::Start(Tag::Item)) = self.events.next() {
            // A list inside an item must not take the item's own checkbox.
            let outer = self.task.take();
            let blocks = self.blocks();
            let marker = match (self.task.take(), first) {
                (Some(true), _) => "☑".to_string(),
                (Some(false), _) => "☐".to_string(),
                (None, Some(n)) => format!("{}.", n + items.len() as u64),
                (None, None) => "•".to_string(),
            };
            self.task = outer;
            items.push(Item { marker, blocks });
        }
        items
    }

    fn rows(&mut self) -> Vec<Vec<String>> {
        let mut rows: Vec<Vec<String>> = vec![];
        while let Some(ev) = self.events.next() {
            match ev {
                Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(vec![]),
                Event::Start(Tag::TableCell) => {
                    let cell = self.inline();
                    if let Some(r) = rows.last_mut() {
                        r.push(cell);
                    }
                }
                Event::End(TagEnd::Table) => break,
                _ => {}
            }
        }
        rows
    }
}

fn is_inline(end: &TagEnd) -> bool {
    matches!(
        end,
        TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image
    )
}

/// Paragraphs and headings that follow each other share a label, with a small gap between them.
fn add_text(out: &mut Vec<Block>, markup: String) {
    if markup.is_empty() {
        return;
    }
    if let Some(Block::Text(t)) = out.last_mut() {
        t.push_str("\n<span size=\"50%\">\n</span>");
        t.push_str(&markup);
    } else {
        out.push(Block::Text(markup));
    }
}

/// Builds the markup of a run of inline content.
#[derive(Default)]
struct Inline {
    markup: String,
    /// For each link or picture being read: whether it opened an `<a>` (they cannot be nested).
    links: Vec<bool>,
}

impl Inline {
    fn push(&mut self, ev: Event) {
        let in_link = self.links.contains(&true);
        match ev {
            Event::Text(t) if in_link => self.markup.push_str(&esc(&t)),
            Event::Text(t) => self.markup.push_str(&linkify(&t)),
            Event::Code(t) => self.markup.push_str(&format!("<tt>{}</tt>", esc(&t))),
            Event::SoftBreak | Event::HardBreak => self.markup.push('\n'),
            // The only way to go to the next line in a table's cell.
            Event::InlineHtml(t)
                if matches!(
                    t.to_ascii_lowercase().replace(' ', "").as_str(),
                    "<br>" | "<br/>"
                ) =>
            {
                self.markup.push('\n')
            }
            Event::InlineHtml(t) | Event::Html(t) => self.markup.push_str(&esc(&t)),
            Event::Start(Tag::Emphasis) => self.markup.push_str("<i>"),
            Event::End(TagEnd::Emphasis) => self.markup.push_str("</i>"),
            Event::Start(Tag::Strong) => self.markup.push_str("<b>"),
            Event::End(TagEnd::Strong) => self.markup.push_str("</b>"),
            Event::Start(Tag::Strikethrough) => self.markup.push_str("<s>"),
            Event::End(TagEnd::Strikethrough) => self.markup.push_str("</s>"),
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                let to = if in_link { None } else { href(&dest_url) };
                if let Some(to) = &to {
                    // The address shows under the pointer: the words may say something else.
                    self.markup.push_str(&format!(
                        "<a href=\"{}\" title=\"{}\">",
                        esc(to),
                        // A title is markup itself.
                        esc(&esc(dest_url.trim_start_matches("note:")))
                    ));
                }
                self.links.push(to.is_some());
            }
            Event::End(TagEnd::Link | TagEnd::Image) if self.links.pop() == Some(true) => {
                self.markup.push_str("</a>");
            }
            _ => {}
        }
    }

    fn take(&mut self) -> String {
        std::mem::take(&mut self.markup).trim().to_string()
    }

    fn flush(&mut self, out: &mut Vec<Block>) {
        let t = self.take();
        add_text(out, t);
    }
}

fn parse(md: &str) -> Vec<Block> {
    // A label's text cannot hold a NUL.
    let md = md.replace('\0', "\u{fffd}");
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    Reader {
        events: TextMergeStream::new(Parser::new_ext(&md, options)),
        task: None,
    }
    .blocks()
}

/// A message as widgets.
pub fn view(md: &str) -> gtk::Widget {
    stack(&parse(md), 8)
}

fn stack(blocks: &[Block], spacing: i32) -> gtk::Widget {
    if let [one] = blocks {
        return widget(one);
    }
    let b = gtk::Box::new(gtk::Orientation::Vertical, spacing);
    for block in blocks {
        b.append(&widget(block));
    }
    b.upcast()
}

fn label(markup: &str, chars: i32) -> gtk::Label {
    let l = gtk::Label::new(None);
    l.set_markup(markup);
    l.set_wrap(true);
    l.set_wrap_mode(pango::WrapMode::WordChar);
    l.set_xalign(0.0);
    l.set_yalign(0.0);
    l.set_selectable(true);
    l.set_max_width_chars(chars);
    l
}

fn widget(block: &Block) -> gtk::Widget {
    match block {
        Block::Text(markup) => label(markup, LINE_CHARS).upcast(),
        Block::Code { lang, text } => code(lang, text),
        Block::Table { align, rows } => table(align, rows),
        Block::List(items) => {
            // The markers have their column: a long item stays aligned under its first word.
            let grid = gtk::Grid::builder()
                .column_spacing(8)
                .row_spacing(4)
                .margin_start(6)
                .build();
            for (row, it) in items.iter().enumerate() {
                let m = gtk::Label::new(Some(&it.marker));
                m.set_xalign(1.0);
                m.set_valign(gtk::Align::Start);
                grid.attach(&m, 0, row as i32, 1, 1);
                grid.attach(&stack(&it.blocks, 4), 1, row as i32, 1, 1);
            }
            grid.upcast()
        }
        Block::Quote(blocks) => {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
            b.add_css_class("rv-quote");
            b.append(&stack(blocks, 8));
            b.upcast()
        }
        Block::Rule => {
            let s = gtk::Separator::new(gtk::Orientation::Horizontal);
            s.add_css_class("rv-md-rule");
            s.upcast()
        }
    }
}

/// A button that copies `text`, and shows for a moment that it did.
pub fn copy_button(text: &str) -> gtk::Button {
    const COPY: &str = "edit-copy-symbolic";
    let b = gtk::Button::from_icon_name(COPY);
    b.add_css_class("flat");
    b.add_css_class("circular");
    b.add_css_class("rv-listen");
    b.set_valign(gtk::Align::Center);
    b.set_tooltip_text(Some(tr!("Copy")));
    b.update_property(&[gtk::accessible::Property::Label(tr!("Copy"))]);
    let text = text.to_string();
    b.connect_clicked(move |b| {
        b.clipboard().set_text(&text);
        b.set_icon_name("object-select-symbolic");
        let b = b.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
            if let Some(b) = b.upgrade() {
                b.set_icon_name(COPY);
            }
        });
    });
    b
}

/// A code block: its lines are never wrapped (it scrolls sideways).
fn code(lang: &str, text: &str) -> gtk::Widget {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("monospace");
    l.set_xalign(0.0);
    l.set_yalign(0.0);
    l.set_selectable(true);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .propagate_natural_height(true)
        .child(&l)
        .build();
    only_sideways(&scroll);
    let name = gtk::Label::new(Some(lang));
    name.add_css_class("caption");
    name.add_css_class("dim-label");
    name.set_xalign(0.0);
    name.set_hexpand(true);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    top.append(&name);
    top.append(&copy_button(text));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.add_css_class("rv-md-code");
    b.append(&top);
    b.append(&scroll);
    b.upcast()
}

/// Leaves the wheel's up and down to the conversation: a scrolled window keeps them even when it only
/// scrolls sideways, and the conversation would stop moving with the pointer over a table.
fn only_sideways(scroll: &gtk::ScrolledWindow) {
    let ctl = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    ctl.set_propagation_phase(gtk::PropagationPhase::Capture);
    ctl.connect_scroll(|ctl, dx, dy| {
        if dx == 0.0 && dy == 0.0 {
            return glib::Propagation::Proceed; // the end of a move: same direction as before
        }
        let sideways = dx.abs() > dy.abs()
            || ctl
                .current_event_state()
                .contains(gdk::ModifierType::SHIFT_MASK);
        let Some(w) = ctl.widget() else {
            return glib::Propagation::Proceed;
        };
        // Its own controllers see this event next, or not.
        for c in w.observe_controllers().iter::<glib::Object>().flatten() {
            if let Ok(c) = c.downcast::<gtk::EventControllerScroll>()
                && &c != ctl
            {
                c.set_propagation_phase(if sideways {
                    gtk::PropagationPhase::Bubble
                } else {
                    gtk::PropagationPhase::None
                });
            }
        }
        glib::Propagation::Proceed
    });
    scroll.add_controller(ctl);
}

/// Characters shown by some markup, and those of its longest word.
fn measure(markup: &str) -> (usize, usize) {
    let text = pango::parse_markup(markup, '\0')
        .map(|(_, t, _)| t.to_string())
        .unwrap_or_default();
    let longest = |it: &mut dyn Iterator<Item = &str>| {
        it.map(|s| s.chars().count()).max().unwrap_or_default()
    };
    (
        longest(&mut text.lines()),
        longest(&mut text.split_whitespace()),
    )
}

fn table(align: &[Alignment], rows: &[Vec<String>]) -> gtk::Widget {
    let grid = gtk::Grid::new();
    grid.set_valign(gtk::Align::Start);
    for (y, row) in rows.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            let markup = if y == 0 {
                format!("<b>{cell}</b>")
            } else {
                cell.clone()
            };
            let l = label(&markup, CELL_CHARS);
            let (chars, word) = measure(cell);
            l.set_width_chars(chars.min(word).min(WORD_CHARS) as i32);
            l.set_xalign(match align.get(x) {
                Some(Alignment::Right) => 1.0,
                Some(Alignment::Center) => 0.5,
                _ => 0.0,
            });
            l.set_justify(match align.get(x) {
                Some(Alignment::Right) => gtk::Justification::Right,
                Some(Alignment::Center) => gtk::Justification::Center,
                _ => gtk::Justification::Left,
            });
            l.set_hexpand(true);
            l.add_css_class("rv-md-cell");
            if y == 0 {
                l.add_css_class("rv-md-head");
            }
            if y + 1 == rows.len() {
                l.add_css_class("rv-md-last");
            }
            grid.attach(&l, x as i32, y as i32, 1, 1);
        }
    }
    let s = Sideways::new(&grid);
    s.add_css_class("rv-md-table");
    s.set_overflow(gtk::Overflow::Hidden);
    s.upcast()
}

glib::wrapper! {
    /// Scrolls its content sideways when there is no room even with its lines wrapped, and is as tall as
    /// the content at the width it gets (a scrolled window asks for a height without looking at the width:
    /// wrapped cells would be cut).
    pub struct Sideways(ObjectSubclass<imp::Sideways>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Sideways {
    fn new(content: &impl IsA<gtk::Widget>) -> Self {
        use gtk::subclass::prelude::ObjectSubclassIsExt;
        let me: Self = glib::Object::new();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(content)
            .build();
        only_sideways(&scroll);
        scroll.set_parent(&me);
        me.imp().content.replace(Some(content.clone().upcast()));
        me.imp().scroll.replace(Some(scroll));
        me
    }
}

mod imp {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    /// Narrowest it gets, and the room of the scroll bar under the content.
    const MIN: i32 = 120;
    const BAR: i32 = 12;

    #[derive(Default)]
    pub struct Sideways {
        pub scroll: RefCell<Option<gtk::ScrolledWindow>>,
        pub content: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sideways {
        const NAME: &'static str = "RvSideways";
        type Type = super::Sideways;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Sideways {
        fn dispose(&self) {
            self.content.take();
            if let Some(s) = self.scroll.take() {
                s.unparent();
            }
        }
    }

    impl WidgetImpl for Sideways {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let content = self.content.borrow();
            let Some(c) = content.as_ref() else {
                return (0, 0, -1, -1);
            };
            let (min, nat, ..) = c.measure(gtk::Orientation::Horizontal, -1);
            if orientation == gtk::Orientation::Horizontal {
                return (min.min(MIN), nat, -1, -1);
            }
            let width = if for_size < 0 { nat } else { for_size };
            let (_, h, ..) = c.measure(gtk::Orientation::Vertical, width.max(min));
            let h = if width < min { h + BAR } else { h };
            (h, h, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(s) = self.scroll.borrow().as_ref() {
                // A widget must be measured before it is given its place.
                s.measure(gtk::Orientation::Horizontal, -1);
                s.allocate(width, height, baseline, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Block {
        Block::Text(s.into())
    }

    #[test]
    fn a_table_right_after_a_line() {
        let b = parse(
            "Voici :\n| Zone | Prix |\n|:--|--:|\n| **Port** | 1<br>2 |\n| `a\\|b` & <x> |\n\nFin",
        );
        assert_eq!(
            b,
            vec![
                text("Voici :"),
                Block::Table {
                    align: vec![Alignment::Left, Alignment::Right],
                    rows: vec![
                        vec!["Zone".into(), "Prix".into()],
                        vec!["<b>Port</b>".into(), "1\n2".into()],
                        vec!["<tt>a|b</tt> &amp; &lt;x&gt;".into(), "".into()],
                    ],
                },
                text("Fin"),
            ]
        );
    }

    #[test]
    fn pipes_alone_are_not_a_table() {
        assert_eq!(parse("a | b\nc | d"), vec![text("a | b\nc | d")]);
    }

    #[test]
    fn lists_nest_and_keep_their_checkbox() {
        let b = parse("3. un\n4. deux\n   - [x] fait\n   - [ ] à faire\n- [ ] dehors\n  - dedans");
        let item = |m: &str, blocks| Item {
            marker: m.into(),
            blocks,
        };
        assert_eq!(
            b,
            vec![
                Block::List(vec![
                    item("3.", vec![text("un")]),
                    item(
                        "4.",
                        vec![
                            text("deux"),
                            Block::List(vec![
                                item("☑", vec![text("fait")]),
                                item("☐", vec![text("à faire")]),
                            ]),
                        ]
                    ),
                ]),
                Block::List(vec![item(
                    "☐",
                    vec![
                        text("dehors"),
                        Block::List(vec![item("•", vec![text("dedans")])]),
                    ]
                )]),
            ]
        );
    }

    #[test]
    fn code_keeps_its_text() {
        assert_eq!(
            parse("```lua title\nlocal a = b < c\n\n  -- **x**\n```\n> cité\n\n---"),
            vec![
                Block::Code {
                    lang: "lua".into(),
                    text: "local a = b < c\n\n  -- **x**".into(),
                },
                Block::Quote(vec![text("cité")]),
                Block::Rule,
            ]
        );
        // Cut in the middle of a block.
        assert_eq!(
            parse("```\nabc"),
            vec![Block::Code {
                lang: "".into(),
                text: "abc".into(),
            }]
        );
    }

    #[test]
    fn lines_and_html_stay_as_written() {
        assert_eq!(
            parse("un\ndeux *trois* ~~quatre~~\n\n<Frame>\nx"),
            vec![text(
                "un\ndeux <i>trois</i> <s>quatre</s>\n<span size=\"50%\">\n</span>&lt;Frame&gt;\nx"
            )]
        );
    }

    #[test]
    fn links() {
        assert_eq!(
            parse("(voir https://a.b/c_d_e?x=1&y=2). [ici](https://a.b) [f](src/a.luau:3)"),
            vec![text(
                "(voir <a href=\"https://a.b/c_d_e?x=1&amp;y=2\">https://a.b/c_d_e?x=1&amp;y=2</a>). \
                 <a href=\"https://a.b\" title=\"https://a.b\">ici</a> f"
            )]
        );
        assert_eq!(
            parse("[![logo](https://a.b/i.png)](https://a.b)"),
            vec![text(
                "<a href=\"https://a.b\" title=\"https://a.b\">logo</a>"
            )]
        );
        let f = tempfile::NamedTempFile::new().unwrap();
        let p = f.path().display();
        assert_eq!(href(&format!("{p}:12:4")), Some(format!("file://{p}")));
        assert_eq!(href("/no/such/file"), None);
        assert_eq!(href("javascript:x"), None);
    }

    #[test]
    fn every_markup_is_valid() {
        fn check(blocks: &[Block]) {
            for b in blocks {
                match b {
                    Block::Text(t) => {
                        // Pango alone does not know links (GtkLabel reads them).
                        let t = t
                            .replace("<a href", "<span lang")
                            .replace("</a>", "</span>");
                        let t = t.replace(" title=", " font_family=");
                        assert!(pango::parse_markup(&t, '\0').is_ok(), "{t}");
                    }
                    Block::List(items) => items.iter().for_each(|i| check(&i.blocks)),
                    Block::Quote(q) => check(q),
                    _ => {}
                }
            }
        }
        for md in [
            "**a *b** c* `d` ~~e",
            "# **T** & `x<y>` [l](https://a.b/\"q\")",
            "- a **b\n- c** <br> <b>d",
            "https:// http://) **https://a.b/** \"https://a.b\"",
            "![i](https://a.b/x 'y') [a [b](https://c.d)](https://e.f)",
            "\0 *a\nb* _c **d_ e**",
        ] {
            check(&parse(md));
        }
    }
}
