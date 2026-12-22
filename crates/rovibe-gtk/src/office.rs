//! The office (Team page): the team drawn as a 1970s studio. On the left, the reception (hire) and the
//! break room, where employees with nothing to do sit, with the reserve's shelf of asset boxes on its
//! wall (opens the Assets page); then floors of three offices, one per
//! employee, with their screen (the CLI), their pile of reports, their mission board and their name
//! plate; an elevator changes floor.
//!
//! Drawn with Cairo in one `DrawingArea` (no web view): the window stays light. Characters are simple
//! shapes for now; the avatars generated from a description come later and take their place.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gtk::cairo::{Context, FontSlant, FontWeight, Format, ImageSurface};
use gtk::glib;
use gtk::prelude::*;
use rovibe_core::look::Look;

/// Offices per floor.
pub const PER_FLOOR: usize = 3;

// Layout, in logical units (scaled to the widget).
const TOP: f64 = 44.0;
const ROOM_H: f64 = 400.0;
const LOBBY_W: f64 = 140.0;
const BREAK_W: f64 = 230.0;
const OFFICE_W: f64 = 290.0;
const LIFT_W: f64 = 76.0;
const FLOOR_H: f64 = 46.0;
const W: f64 = LOBBY_W + BREAK_W + OFFICE_W * PER_FLOOR as f64 + LIFT_W;
const H: f64 = TOP + ROOM_H;

// Rétro 70 palette.
type Rgb = (f64, f64, f64);
const fn rgb(hex: u32) -> Rgb {
    (
        ((hex >> 16) & 0xff) as f64 / 255.0,
        ((hex >> 8) & 0xff) as f64 / 255.0,
        (hex & 0xff) as f64 / 255.0,
    )
}
const INK: Rgb = rgb(0x2a1a10);
const WOOD: Rgb = rgb(0x3a2416);
const WOOD_LIGHT: Rgb = rgb(0x6b3e22);
const CREAM: Rgb = rgb(0xf3e3c3);
const ORANGE: Rgb = rgb(0xe8622c);
const MUSTARD: Rgb = rgb(0xf2b33d);
const RED: Rgb = rgb(0xc8341c);
const TEAL: Rgb = rgb(0x2f7f7a);
const SAGE: Rgb = rgb(0x5d8a8a);
/// The offices' walls, in turn (hex, for `look::shirt_on`).
const WALLS: [u32; 3] = [0xe8a23a, 0xd9643a, 0x8f9a45];
/// Behind those on the break room's sofa: the room's wall and the sofa (SAGE, ORANGE).
const SOFA_BEHIND: [u32; 2] = [0x5d8a8a, 0xe8622c];
/// The inside of an employee's screen.
const SCREEN_W: f64 = 58.0;
const SCREEN_H: f64 = 34.0;

/// What an employee is doing, as the office shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    /// In a session that works: at the desk, typing, screen on.
    Working,
    /// Their session waits for the user: at the desk, a question mark.
    Waiting,
    /// Finished with a report not read yet: at the desk, the report on top of the pile.
    Done,
    /// Nothing to do: in the break room.
    Free,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub slug: String,
    pub name: String,
    /// Shown on the name plate: the CLI and the specialty.
    pub role: String,
    pub doing: Doing,
    pub unread: usize,
    /// The open mission on the board.
    pub mission: Option<String>,
    /// They talk with a colleague: whom they wait for, or whose question they answer.
    pub talk: Option<Talk>,
    /// Their sub-agents at work (interns at the side table): what each one does.
    pub interns: Vec<String>,
    /// While they work: the newest Studio capture of their session, shown on their screen.
    pub capture: Option<std::path::PathBuf>,
    /// Their clothes, hair and face (kept in their folder, drawn at random when hired).
    pub look: Look,
}

/// A conversation between two employees, by the other one's name.
#[derive(Debug, Clone, PartialEq)]
pub enum Talk {
    /// They wait for this colleague's answer.
    Asks(String),
    /// They answer this colleague.
    Answers(String),
}

/// What a click hit.
#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    /// The employee: the chat window.
    Person(String),
    /// Their screen: the CLI.
    Screen(String),
    /// Their pile of reports.
    Reports(String),
    /// Their mission board.
    Board(String),
    /// Their name plate: profile and settings.
    Plate(String),
    Recruit,
    Floor(usize),
    /// The reserve's shelf: the asset library.
    Reserve,
}

impl Hit {
    /// The employee it belongs to (themselves or their desk).
    pub fn employee(&self) -> Option<&str> {
        match self {
            Hit::Person(s) | Hit::Screen(s) | Hit::Reports(s) | Hit::Board(s) | Hit::Plate(s) => {
                Some(s)
            }
            _ => None,
        }
    }
}

/// What the reserve's shelf shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reserve {
    pub assets: i64,
    /// Taken from the library in the last 30 days.
    pub reused: i64,
    /// Guessed descriptions to read again.
    pub to_review: i64,
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

pub struct Office {
    pub root: gtk::Widget,
    area: gtk::DrawingArea,
    people: RefCell<Vec<Person>>,
    reserve: Cell<Reserve>,
    floor: Cell<usize>,
    hits: RefCell<Vec<(Rect, Hit, String)>>,
    hover: RefCell<Option<Hit>>,
    /// Scale and offset of the last drawing (widget = logical * scale + offset).
    view: Cell<(f64, f64, f64)>,
    start: Instant,
    on_hit: Rc<dyn Fn(Hit)>,
    /// A right click on an employee or their desk: their slug and where (widget coordinates).
    on_menu: Rc<dyn Fn(String, f64, f64)>,
    /// Captures shrunk to the screen's size, by file.
    thumbs: RefCell<std::collections::HashMap<std::path::PathBuf, ImageSurface>>,
}

fn set(cr: &Context, c: Rgb) {
    cr.set_source_rgb(c.0, c.1, c.2);
}

fn rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, c: Rgb) {
    set(cr, c);
    cr.rectangle(x, y, w, h);
    let _ = cr.fill();
}

fn rounded(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        1.5 * std::f64::consts::PI,
    );
    cr.close_path();
}

fn fill_rounded(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64, c: Rgb) {
    set(cr, c);
    rounded(cr, x, y, w, h, r);
    let _ = cr.fill();
}

fn font(cr: &Context, size: f64, bold: bool) {
    // Signs and names in the title font, small print in the text font (theme.rs ships both).
    cr.select_font_face(
        if bold {
            crate::theme::TITLE_FONT
        } else {
            crate::theme::TEXT_FONT
        },
        FontSlant::Normal,
        if bold {
            FontWeight::Bold
        } else {
            FontWeight::Normal
        },
    );
    cr.set_font_size(size);
}

fn text_w(cr: &Context, t: &str) -> f64 {
    cr.text_extents(t).map(|e| e.x_advance()).unwrap_or(0.0)
}

/// Text cut with an ellipsis to fit `max`.
fn fit(cr: &Context, t: &str, max: f64) -> String {
    if text_w(cr, t) <= max {
        return t.to_string();
    }
    let mut s: String = t.to_string();
    while !s.is_empty() && text_w(cr, &format!("{s}…")) > max {
        s.pop();
    }
    format!("{}…", s.trim_end())
}

fn text(cr: &Context, x: f64, y: f64, t: &str, c: Rgb) {
    set(cr, c);
    cr.move_to(x, y);
    let _ = cr.show_text(t);
}

fn centered(cr: &Context, cx: f64, y: f64, t: &str, c: Rgb) {
    let w = text_w(cr, t);
    text(cr, cx - w / 2.0, y, t, c);
}

/// Words wrapped on at most `lines` lines of `max` width.
fn wrap(cr: &Context, t: &str, max: f64, lines: usize) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    for w in t.split_whitespace() {
        let cand = if cur.is_empty() {
            w.to_string()
        } else {
            format!("{cur} {w}")
        };
        if text_w(cr, &cand) <= max || cur.is_empty() {
            cur = cand;
        } else {
            out.push(std::mem::take(&mut cur));
            cur = w.to_string();
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.len() > lines {
        out.truncate(lines);
        let last = out.pop().unwrap_or_default();
        out.push(fit(cr, &format!("{last} …"), max));
    }
    out.into_iter().map(|l| fit(cr, &l, max)).collect()
}

fn hex(c: u32) -> Rgb {
    rgb(c)
}

/// `c`, darker (`k` < 1) or lighter (`k` > 1).
fn shade(c: Rgb, k: f64) -> Rgb {
    let f = |v: f64| {
        if k <= 1.0 {
            v * k
        } else {
            v + (1.0 - v) * (k - 1.0)
        }
    };
    (f(c.0), f(c.1), f(c.2))
}

/// A character: `x` is the middle, `y` the seat (or the floor when standing), `s` the size.
/// `behind` is the colour they are drawn on (their office's wall, the sofa…): their shirt never
/// melts into it.
#[allow(clippy::too_many_arguments)]
fn character(
    cr: &Context,
    look: &Look,
    behind: &[u32],
    x: f64,
    y: f64,
    s: f64,
    t: f64,
    typing: bool,
) {
    use std::f64::consts::{PI, TAU};
    let shirt = hex(look.shirt_on(behind));
    let accent = hex(look.accent_on(behind));
    let skin = hex(look.skin_rgb());
    let hair = hex(look.hair_rgb());
    let top = look.top();
    let style = look.hairstyle();
    let extra = look.extra();
    let phase = (look.seed % 100) as f64 / 16.0;
    let bob = ((t * 2.2 + phase).sin() * 1.5).round() * s;
    // A point of the body, in units of the drawing (0 = the seat, up is negative).
    let px = |v: f64| x + v * s;
    let py = |v: f64| y + v * s + bob;
    let hy = py(-60.0);

    // Behind the head: hood, long hair, ponytail, afro.
    if top == "hoodie" {
        set(cr, shade(shirt, 0.82));
        cr.arc(x, hy + 3.0 * s, 20.0 * s, 0.0, TAU);
        let _ = cr.fill();
    }
    match style {
        "long" => fill_rounded(
            cr,
            px(-17.0),
            hy - 6.0 * s,
            34.0 * s,
            30.0 * s,
            8.0 * s,
            hair,
        ),
        "ponytail" => {
            set(cr, hair);
            cr.save().ok();
            cr.translate(px(17.0), hy + 4.0 * s);
            cr.scale(6.0 * s, 13.0 * s);
            cr.arc(0.0, 0.0, 1.0, 0.0, TAU);
            cr.restore().ok();
            let _ = cr.fill();
        }
        "afro" => {
            set(cr, hair);
            cr.arc(x, hy - 4.0 * s, 22.0 * s, 0.0, TAU);
            let _ = cr.fill();
        }
        _ => {}
    }

    // Arms: typing moves them in turn. Short sleeves show the forearm.
    let (la, ra) = if typing {
        (
            ((t * 9.0 + phase).sin() * 3.0) * s,
            ((t * 9.0 + phase + 1.7).sin() * 3.0) * s,
        )
    } else {
        (0.0, 0.0)
    };
    let short = matches!(top, "tshirt" | "ringer" | "graphic" | "polo" | "overalls");
    let sleeve = if top == "overalls" { accent } else { shirt };
    for (ax, d) in [(-24.0, la), (15.0, ra)] {
        if short {
            fill_rounded(cr, px(ax), py(-34.0) + d, 9.0 * s, 26.0 * s, 4.5 * s, skin);
            fill_rounded(
                cr,
                px(ax - 0.5),
                py(-35.0) + d,
                10.0 * s,
                12.0 * s,
                4.5 * s,
                sleeve,
            );
            if top == "ringer" {
                rect(cr, px(ax - 0.5), py(-26.0) + d, 10.0 * s, 2.5 * s, accent);
            }
        } else {
            fill_rounded(cr, px(ax), py(-34.0) + d, 9.0 * s, 26.0 * s, 4.5 * s, shirt);
            if top == "stripes" {
                for k in 0..3 {
                    rect(
                        cr,
                        px(ax),
                        py(-29.0 + k as f64 * 7.0) + d,
                        9.0 * s,
                        2.5 * s,
                        accent,
                    );
                }
            }
        }
    }

    // Body.
    let body = if top == "overalls" { accent } else { shirt };
    fill_rounded(cr, px(-19.0), py(-44.0), 38.0 * s, 46.0 * s, 12.0 * s, body);
    // A crew neck: a little skin under the chin.
    let crew = |c: Rgb| {
        set(cr, c);
        cr.arc(x, py(-44.0), 6.5 * s, 0.0, PI);
        let _ = cr.fill();
    };
    match top {
        "tshirt" => crew(skin),
        "ringer" => {
            set(cr, accent);
            cr.arc(x, py(-44.0), 8.5 * s, 0.0, PI);
            let _ = cr.fill();
            crew(skin);
        }
        "stripes" => {
            cr.save().ok();
            rounded(cr, px(-19.0), py(-44.0), 38.0 * s, 46.0 * s, 12.0 * s);
            cr.clip();
            for k in 0..7 {
                rect(
                    cr,
                    px(-19.0),
                    py(-38.0 + k as f64 * 7.0),
                    38.0 * s,
                    3.0 * s,
                    accent,
                );
            }
            cr.restore().ok();
            crew(skin);
        }
        "polo" => {
            set(cr, skin);
            cr.move_to(px(-5.0), py(-44.0));
            cr.line_to(x, py(-36.0));
            cr.line_to(px(5.0), py(-44.0));
            let _ = cr.fill();
            set(cr, shade(shirt, 1.25));
            for side in [-1.0, 1.0] {
                cr.move_to(x, py(-44.0));
                cr.line_to(px(side * 11.0), py(-45.0));
                cr.line_to(px(side * 7.0), py(-38.0));
                let _ = cr.fill();
            }
            set(cr, INK);
            for k in 0..2 {
                cr.arc(x, py(-32.0 + k as f64 * 6.0), 1.3 * s, 0.0, TAU);
                let _ = cr.fill();
            }
        }
        "graphic" => {
            crew(skin);
            // A 70s sun: a disc with bands.
            cr.save().ok();
            cr.arc(x, py(-22.0), 8.0 * s, 0.0, TAU);
            cr.clip();
            rect(cr, px(-8.0), py(-30.0), 16.0 * s, 16.0 * s, accent);
            for k in 0..3 {
                rect(
                    cr,
                    px(-8.0),
                    py(-22.0 + k as f64 * 3.5),
                    16.0 * s,
                    1.6 * s,
                    shirt,
                );
            }
            cr.restore().ok();
        }
        "hoodie" => {
            crew(skin);
            // Strings and the front pocket.
            set(cr, CREAM);
            cr.set_line_width(1.4 * s);
            for dx in [-4.0, 4.0] {
                cr.move_to(px(dx), py(-42.0));
                cr.line_to(px(dx), py(-30.0));
            }
            let _ = cr.stroke();
            fill_rounded(
                cr,
                px(-11.0),
                py(-18.0),
                22.0 * s,
                12.0 * s,
                4.0 * s,
                shade(shirt, 0.82),
            );
        }
        "turtleneck" => {}
        "overalls" => {
            crew(skin);
            // The bib and its straps.
            set(cr, shirt);
            cr.set_line_width(3.5 * s);
            for side in [-1.0, 1.0] {
                cr.move_to(px(side * 10.0), py(-26.0));
                cr.line_to(px(side * 13.0), py(-44.0));
            }
            let _ = cr.stroke();
            fill_rounded(cr, px(-12.0), py(-28.0), 24.0 * s, 30.0 * s, 4.0 * s, shirt);
            rect(cr, px(-19.0), py(-12.0), 38.0 * s, 14.0 * s, shirt);
            set(cr, MUSTARD);
            for side in [-1.0, 1.0] {
                cr.arc(px(side * 8.0), py(-25.0), 1.8 * s, 0.0, TAU);
                let _ = cr.fill();
            }
        }
        "shirt_tie" => {
            set(cr, CREAM);
            for side in [-1.0, 1.0] {
                cr.move_to(x, py(-38.0));
                cr.line_to(px(side * 9.0), py(-45.0));
                cr.line_to(px(side * 9.0), py(-38.0));
                let _ = cr.fill();
            }
            set(cr, accent);
            cr.move_to(px(-2.5), py(-41.0));
            cr.line_to(px(2.5), py(-41.0));
            cr.line_to(px(4.0), py(-16.0));
            cr.line_to(x, py(-12.0));
            cr.line_to(px(-4.0), py(-16.0));
            let _ = cr.fill();
        }
        "cardigan" => {
            // Open over a cream top.
            rect(cr, px(-6.0), py(-44.0), 12.0 * s, 46.0 * s, CREAM);
            crew(skin);
            set(cr, INK);
            for k in 0..3 {
                cr.arc(px(-8.5), py(-30.0 + k as f64 * 8.0), 1.3 * s, 0.0, TAU);
                let _ = cr.fill();
            }
        }
        _ => crew(skin),
    }

    // Head.
    set(cr, skin);
    cr.arc(x, hy, 15.0 * s, 0.0, TAU);
    let _ = cr.fill();
    if top == "turtleneck" {
        fill_rounded(
            cr,
            px(-10.0),
            py(-49.0),
            20.0 * s,
            9.0 * s,
            4.0 * s,
            shade(shirt, 0.88),
        );
    }

    // Hair on top.
    let cap = |r: f64| {
        set(cr, hair);
        cr.arc(x, hy - 2.0 * s, r * s, PI, TAU);
        let _ = cr.fill();
    };
    match style {
        "short" => cap(16.0),
        "long" => {
            cap(16.0);
            rect(cr, px(-16.0), hy - 2.0 * s, 5.0 * s, 22.0 * s, hair);
            rect(cr, px(11.0), hy - 2.0 * s, 5.0 * s, 22.0 * s, hair);
        }
        "bun" => {
            cap(16.0);
            set(cr, hair);
            cr.arc(x, hy - 19.0 * s, 7.0 * s, 0.0, TAU);
            let _ = cr.fill();
        }
        "afro" => cap(17.0),
        "bald" => {
            rect(cr, px(-15.5), hy - 3.0 * s, 4.0 * s, 7.0 * s, hair);
            rect(cr, px(11.5), hy - 3.0 * s, 4.0 * s, 7.0 * s, hair);
        }
        "mohawk" => {
            fill_rounded(
                cr,
                px(-3.5),
                hy - 23.0 * s,
                7.0 * s,
                16.0 * s,
                3.0 * s,
                hair,
            );
        }
        "ponytail" => {
            cap(16.0);
            rect(cr, px(14.0), hy - 3.0 * s, 4.0 * s, 4.0 * s, accent);
        }
        "curly" => {
            set(cr, hair);
            for k in 0..7 {
                let a = PI + PI * k as f64 / 6.0;
                cr.arc(
                    x + a.cos() * 13.0 * s,
                    hy - 3.0 * s + a.sin() * 12.0 * s,
                    5.5 * s,
                    0.0,
                    TAU,
                );
                let _ = cr.fill();
            }
        }
        "fringe" => {
            cap(16.0);
            fill_rounded(
                cr,
                px(-14.0),
                hy - 9.0 * s,
                28.0 * s,
                6.5 * s,
                3.0 * s,
                hair,
            );
        }
        _ => cap(16.0),
    }
    if extra == "headband" {
        rect(cr, px(-15.0), hy - 8.0 * s, 30.0 * s, 4.0 * s, accent);
    }

    // Beard under the face, before the mouth.
    if extra == "beard" {
        set(cr, hair);
        cr.arc(x, hy, 15.0 * s, 0.45, PI - 0.45);
        let _ = cr.fill();
    }

    // Eyes, blinking now and then.
    let blink = ((t + phase) % 4.0) < 0.12;
    set(cr, INK);
    if blink {
        cr.set_line_width(1.6 * s);
        for dx in [-5.5, 5.5] {
            cr.move_to(x + (dx - 2.5) * s, hy + 3.0 * s);
            cr.line_to(x + (dx + 2.5) * s, hy + 3.0 * s);
        }
        let _ = cr.stroke();
    } else {
        for dx in [-5.5, 5.5] {
            cr.arc(x + dx * s, hy + 3.0 * s, 2.0 * s, 0.0, TAU);
            let _ = cr.fill();
        }
    }
    match extra {
        "glasses" => {
            set(cr, INK);
            cr.set_line_width(1.3 * s);
            for dx in [-5.5, 5.5] {
                cr.rectangle(x + (dx - 4.5) * s, hy - 0.5 * s, 9.0 * s, 7.0 * s);
            }
            cr.move_to(px(-1.0), hy + 2.0 * s);
            cr.line_to(px(1.0), hy + 2.0 * s);
            let _ = cr.stroke();
        }
        "round_glasses" => {
            set(cr, INK);
            cr.set_line_width(1.3 * s);
            for dx in [-5.5, 5.5] {
                cr.new_sub_path();
                cr.arc(x + dx * s, hy + 3.0 * s, 4.5 * s, 0.0, TAU);
            }
            let _ = cr.stroke();
        }
        "freckles" => {
            set(cr, shade(skin, 0.72));
            for (dx, dy) in [
                (-8.0, 7.0),
                (-6.0, 9.0),
                (-9.5, 9.5),
                (8.0, 7.0),
                (6.0, 9.0),
                (9.5, 9.5),
            ] {
                cr.arc(px(dx), hy + dy * s, 0.8 * s, 0.0, TAU);
                let _ = cr.fill();
            }
        }
        "earrings" => {
            set(cr, MUSTARD);
            for dx in [-15.0, 15.0] {
                cr.arc(px(dx), hy + 7.0 * s, 1.8 * s, 0.0, TAU);
                let _ = cr.fill();
            }
        }
        "moustache" => {
            fill_rounded(cr, px(-6.0), hy + 6.5 * s, 12.0 * s, 3.5 * s, 1.7 * s, hair);
        }
        _ => {}
    }
    // Smile (light on a beard).
    set(cr, if extra == "beard" { CREAM } else { INK });
    cr.set_line_width(1.6 * s);
    let my = if extra == "moustache" { 7.5 } else { 6.0 };
    cr.new_sub_path();
    cr.arc(x, hy + my * s, 5.0 * s, 0.3, PI - 0.3);
    let _ = cr.stroke();
}

/// A speech bubble with one sign above a character.
fn bubble(cr: &Context, x: f64, y: f64, sign: &str, c: Rgb, t: f64) {
    let lift = (t * 3.0).sin() * 2.0;
    fill_rounded(cr, x - 14.0, y - 30.0 + lift, 28.0, 24.0, 8.0, CREAM);
    set(cr, CREAM);
    cr.move_to(x - 4.0, y - 7.0 + lift);
    cr.line_to(x, y + 1.0 + lift);
    cr.line_to(x + 4.0, y - 7.0 + lift);
    let _ = cr.fill();
    font(cr, 17.0, true);
    centered(cr, x, y - 12.0 + lift, sign, c);
}

/// The bubble of someone talking with a colleague: their name.
fn talk_bubble(cr: &Context, x: f64, y: f64, name: &str, t: f64) {
    let lift = (t * 3.0).sin() * 2.0;
    font(cr, 12.0, true);
    let label = fit(cr, name, 76.0);
    let w = text_w(cr, &label) + 18.0;
    fill_rounded(cr, x - 14.0, y - 30.0 + lift, w, 24.0, 8.0, TEAL);
    set(cr, TEAL);
    cr.move_to(x - 4.0, y - 7.0 + lift);
    cr.line_to(x - 4.0, y + 1.0 + lift);
    cr.line_to(x + 6.0, y - 7.0 + lift);
    let _ = cr.fill();
    text(cr, x - 5.0, y - 14.0 + lift, &label, CREAM);
}

impl Office {
    pub fn new(on_hit: Rc<dyn Fn(Hit)>, on_menu: Rc<dyn Fn(String, f64, f64)>) -> Rc<Office> {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_content_height(260);
        area.set_has_tooltip(true);
        // As wide as the page, as tall as the drawing needs (up to a cap,
        // so a very wide window doesn't push everything else away).
        area.connect_resize(|a, w, _| {
            let want = ((w as f64 * H / W) as i32).clamp(200, 620);
            if a.content_height() != want {
                // Not during this allocation: GTK would ignore it.
                let a = a.clone();
                glib::idle_add_local_once(move || a.set_content_height(want));
            }
        });
        let o = Rc::new(Office {
            root: area.clone().upcast(),
            area: area.clone(),
            people: RefCell::default(),
            reserve: Cell::new(Reserve::default()),
            floor: Cell::new(0),
            hits: RefCell::default(),
            hover: RefCell::default(),
            view: Cell::new((1.0, 0.0, 0.0)),
            start: Instant::now(),
            on_hit,
            on_menu,
            thumbs: RefCell::default(),
        });
        let weak = Rc::downgrade(&o);
        area.set_draw_func(move |_, cr, w, h| {
            if let Some(o) = weak.upgrade() {
                o.draw(cr, w as f64, h as f64);
            }
        });
        // Clicks.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&o);
        click.connect_released(move |_, _, x, y| {
            if let Some(o) = weak.upgrade() {
                if let Some(h) = o.hit_at(x, y) {
                    match h {
                        Hit::Floor(f) => o.show_floor(f),
                        h => (o.on_hit)(h),
                    }
                }
            }
        });
        area.add_controller(click);
        // Right click (or a long press on a touch screen) on an employee: their menu.
        let right = gtk::GestureClick::builder().button(3).build();
        let weak = Rc::downgrade(&o);
        right.connect_pressed(move |g, _, x, y| {
            if let Some(o) = weak.upgrade() {
                if let Some(slug) = o
                    .hit_at(x, y)
                    .and_then(|h| h.employee().map(str::to_string))
                {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    (o.on_menu)(slug, x, y);
                }
            }
        });
        area.add_controller(right);
        let long = gtk::GestureLongPress::new();
        long.set_touch_only(true);
        let weak = Rc::downgrade(&o);
        long.connect_pressed(move |g, x, y| {
            if let Some(o) = weak.upgrade() {
                if let Some(slug) = o
                    .hit_at(x, y)
                    .and_then(|h| h.employee().map(str::to_string))
                {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    (o.on_menu)(slug, x, y);
                }
            }
        });
        area.add_controller(long);
        // Hover: a hand and a highlight on what can be clicked.
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(&o);
        motion.connect_motion(move |_, x, y| {
            if let Some(o) = weak.upgrade() {
                let h = o.hit_at(x, y);
                o.area
                    .set_cursor_from_name(if h.is_some() { Some("pointer") } else { None });
                *o.hover.borrow_mut() = h;
            }
        });
        let weak = Rc::downgrade(&o);
        motion.connect_leave(move |_| {
            if let Some(o) = weak.upgrade() {
                *o.hover.borrow_mut() = None;
            }
        });
        area.add_controller(motion);
        let weak = Rc::downgrade(&o);
        area.connect_query_tooltip(move |_, x, y, _, tip| {
            let Some(o) = weak.upgrade() else {
                return false;
            };
            let hits = o.hits.borrow();
            let (s, ox, oy) = o.view.get();
            let (lx, ly) = ((x as f64 - ox) / s, (y as f64 - oy) / s);
            match hits.iter().rev().find(|(r, _, _)| r.contains(lx, ly)) {
                Some((_, _, t)) if !t.is_empty() => {
                    tip.set_text(Some(t));
                    true
                }
                _ => false,
            }
        });
        // Scrolling changes floor.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = Rc::downgrade(&o);
        scroll.connect_scroll(move |_, _, dy| {
            if let Some(o) = weak.upgrade() {
                let f = o.floor.get();
                if dy > 0.0 && f + 1 < o.floors() {
                    o.show_floor(f + 1);
                } else if dy < 0.0 && f > 0 {
                    o.show_floor(f - 1);
                }
            }
            glib::Propagation::Stop
        });
        area.add_controller(scroll);
        // A dozen frames a second while shown: enough for breathing and typing.
        let last = Cell::new(0i64);
        area.add_tick_callback(move |w, clock| {
            let t = clock.frame_time();
            if t - last.get() > 80_000 {
                last.set(t);
                w.queue_draw();
            }
            glib::ControlFlow::Continue
        });
        o
    }

    /// The team to show.
    /// A capture shrunk to the screen (twice its size, for sharp HiDPI), cut to fill it.
    fn thumb(&self, path: &std::path::Path) -> Option<ImageSurface> {
        if let Some(t) = self.thumbs.borrow().get(path) {
            return Some(t.clone());
        }
        let tex = gtk::gdk::Texture::from_filename(path).ok()?;
        let (w, h) = (tex.width(), tex.height());
        if w <= 0 || h <= 0 {
            return None;
        }
        let stride = w as usize * 4;
        let mut data = vec![0u8; stride * h as usize];
        // Premultiplied BGRA in memory: cairo's ARGB32 on little-endian machines.
        tex.download(&mut data, stride);
        let big = ImageSurface::create_for_data(data, Format::ARgb32, w, h, stride as i32).ok()?;
        let (tw, th) = (SCREEN_W * 2.0, SCREEN_H * 2.0);
        let small = ImageSurface::create(Format::ARgb32, tw as i32, th as i32).ok()?;
        {
            let cr = Context::new(&small).ok()?;
            let sc = (tw / w as f64).max(th / h as f64);
            cr.translate((tw - w as f64 * sc) / 2.0, (th - h as f64 * sc) / 2.0);
            cr.scale(sc, sc);
            cr.set_source_surface(&big, 0.0, 0.0).ok()?;
            cr.paint().ok()?;
        }
        let mut cache = self.thumbs.borrow_mut();
        if cache.len() > 16 {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), small.clone());
        Some(small)
    }

    pub fn set_people(&self, people: Vec<Person>) {
        *self.people.borrow_mut() = people;
        if self.floor.get() >= self.floors() {
            self.floor.set(self.floors() - 1);
        }
        self.area.queue_draw();
    }

    pub fn set_reserve(&self, r: Reserve) {
        if self.reserve.get() != r {
            self.reserve.set(r);
            self.area.queue_draw();
        }
    }

    pub fn floors(&self) -> usize {
        self.people.borrow().len().div_ceil(PER_FLOOR).max(1)
    }

    pub fn show_floor(&self, f: usize) {
        self.floor.set(f.min(self.floors() - 1));
        self.area.queue_draw();
    }

    /// Shows the floor of an employee.
    pub fn show_person(&self, slug: &str) {
        if let Some(i) = self.people.borrow().iter().position(|p| p.slug == slug) {
            self.floor.set(i / PER_FLOOR);
        }
        self.area.queue_draw();
    }

    /// The middle of an employee in the last drawing, in widget coordinates.
    pub fn where_is(&self, slug: &str) -> Option<(f64, f64)> {
        let (s, ox, oy) = self.view.get();
        self.hits
            .borrow()
            .iter()
            .find(|(_, h, _)| matches!(h, Hit::Person(p) if p == slug))
            .map(|(r, _, _)| ((r.x + r.w / 2.0) * s + ox, (r.y + r.h / 2.0) * s + oy))
    }

    fn hit_at(&self, x: f64, y: f64) -> Option<Hit> {
        let (s, ox, oy) = self.view.get();
        let (lx, ly) = ((x - ox) / s, (y - oy) / s);
        self.hits
            .borrow()
            .iter()
            .rev()
            .find(|(r, _, _)| r.contains(lx, ly))
            .map(|(_, h, _)| h.clone())
    }

    fn hit(&self, x: f64, y: f64, w: f64, h: f64, what: Hit, tip: String) {
        self.hits
            .borrow_mut()
            .push((Rect { x, y, w, h }, what, tip));
    }

    /// The reserve: a wall shelf of asset boxes (more boxes as the library grows), its sign, and how
    /// much was reused lately. A red badge counts the descriptions to read again.
    fn draw_reserve(&self, cr: &Context, x: f64, y: f64) {
        let r = self.reserve.get();
        let (w, h) = (130.0, 112.0);
        let hov = self.hovered(&Hit::Reserve);
        // Sign.
        fill_rounded(
            cr,
            x + 22.0,
            y,
            w - 44.0,
            20.0,
            4.0,
            if hov { ORANGE } else { MUSTARD },
        );
        font(cr, 12.0, true);
        centered(cr, x + w / 2.0, y + 14.5, tr!("Reserve"), INK);
        // Shelf: frame and three planks.
        let top = y + 26.0;
        fill_rounded(cr, x, top, w, h - 26.0, 4.0, WOOD_LIGHT);
        rect(cr, x + 5.0, top + 5.0, w - 10.0, h - 36.0, rgb(0x4a3326));
        let box_c = [rgb(0xc89b5a), rgb(0xb5844a), rgb(0xd8ad6a)];
        // One box per asset up to a dozen, then the shelves stay full.
        let boxes = r.assets.clamp(0, 12) as usize;
        for shelf in 0..3 {
            let py = top + 5.0 + (shelf as f64 + 1.0) * 25.0;
            rect(cr, x + 3.0, py, w - 6.0, 4.0, WOOD_LIGHT);
            for b in 0..4 {
                let i = shelf * 4 + b;
                if i >= boxes {
                    break;
                }
                let bw = 22.0 + ((i * 7) % 5) as f64;
                let bh = 14.0 + ((i * 5) % 4) as f64;
                let bx = x + 9.0 + b as f64 * 29.0;
                rect(cr, bx, py - bh, bw, bh, box_c[i % 3]);
                rect(cr, bx + 4.0, py - bh + 4.0, bw - 8.0, 4.0, CREAM);
            }
        }
        if r.assets == 0 {
            font(cr, 10.5, false);
            centered(cr, x + w / 2.0, top + 48.0, tr!("Empty for now"), CREAM);
        }
        // Badge: to read again.
        if r.to_review > 0 {
            let label = r.to_review.min(99).to_string();
            set(cr, RED);
            cr.arc(x + w - 4.0, top + 2.0, 10.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            font(cr, 10.5, true);
            centered(cr, x + w - 4.0, top + 6.0, &label, CREAM);
        }
        // Caption.
        font(cr, 10.5, false);
        let caption = tr!("{n} assets · {r} reused", n = r.assets, r = r.reused);
        centered(cr, x + w / 2.0, y + h + 14.0, &caption, CREAM);
        let mut tip = tr!(
            "The reserve: {n} assets, {r} taken again in the last 30 days instead of being made anew. Click to open it.",
            n = r.assets,
            r = r.reused
        )
        .to_string();
        if r.to_review > 0 {
            tip.push(' ');
            tip.push_str(&tr!("{n} descriptions to read again.", n = r.to_review));
        }
        self.hit(x, y, w, h + 18.0, Hit::Reserve, tip);
    }

    fn hovered(&self, h: &Hit) -> bool {
        self.hover.borrow().as_ref() == Some(h)
    }

    fn draw(&self, cr: &Context, w: f64, h: f64) {
        let s = (w / W).min(h / H);
        let (ox, oy) = ((w - W * s) / 2.0, (h - H * s) / 2.0);
        self.view.set((s, ox, oy));
        self.hits.borrow_mut().clear();
        cr.translate(ox, oy);
        cr.scale(s, s);
        let t = self.start.elapsed().as_secs_f64();
        let people = self.people.borrow();
        let floors = self.floors();
        let floor = self.floor.get().min(floors - 1);

        // The building: ink frame, header with the floors.
        fill_rounded(cr, 0.0, 0.0, W, H, 14.0, INK);
        font(cr, 19.0, true);
        text(cr, 18.0, 29.0, tr!("The studio"), CREAM);
        font(cr, 13.0, false);
        let fl = tr!("Floor {n} of {m}", n = floor + 1, m = floors);
        text(cr, 140.0, 28.0, &fl, MUSTARD);
        // Mini-map: one pill per floor, numbered.
        let mut px = W - 16.0;
        for f in (0..floors).rev() {
            let label = (f + 1).to_string();
            font(cr, 12.0, true);
            let pw = text_w(cr, &label) + 18.0;
            px -= pw + 6.0;
            let busy = people
                .iter()
                .skip(f * PER_FLOOR)
                .take(PER_FLOOR)
                .any(|p| p.doing == Doing::Waiting);
            fill_rounded(
                cr,
                px,
                12.0,
                pw,
                22.0,
                11.0,
                if f == floor { ORANGE } else { WOOD_LIGHT },
            );
            centered(cr, px + pw / 2.0, 27.5, &label, CREAM);
            if busy {
                set(cr, RED);
                cr.arc(px + pw - 3.0, 14.0, 4.0, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
            }
            self.hit(
                px,
                12.0,
                pw,
                22.0,
                Hit::Floor(f),
                tr!("Floor {n}", n = f + 1),
            );
        }

        // Reception.
        let y0 = TOP;
        let floor_y = y0 + ROOM_H - FLOOR_H;
        rect(cr, 0.0, y0, LOBBY_W, ROOM_H, CREAM);
        for (i, c) in [ORANGE, MUSTARD, RED].iter().enumerate() {
            rect(cr, 0.0, y0 + 18.0 + i as f64 * 9.0, LOBBY_W, 9.0, *c);
        }
        rect(cr, 0.0, floor_y, LOBBY_W + BREAK_W, FLOOR_H, WOOD);
        font(cr, 15.0, true);
        centered(cr, LOBBY_W / 2.0, y0 + 76.0, tr!("Reception"), INK);
        // Counter and the hiring sign.
        fill_rounded(cr, 14.0, floor_y - 70.0, LOBBY_W - 28.0, 70.0, 6.0, MUSTARD);
        rect(cr, 14.0, floor_y - 70.0, LOBBY_W - 28.0, 8.0, WOOD_LIGHT);
        let hov = self.hovered(&Hit::Recruit);
        fill_rounded(
            cr,
            18.0,
            y0 + 110.0,
            LOBBY_W - 36.0,
            46.0,
            10.0,
            if hov { ORANGE } else { RED },
        );
        font(cr, 15.0, true);
        centered(cr, LOBBY_W / 2.0, y0 + 139.0, tr!("Recruit +"), CREAM);
        self.hit(
            18.0,
            y0 + 110.0,
            LOBBY_W - 36.0,
            46.0,
            Hit::Recruit,
            tr!("Hire a new employee").to_string(),
        );
        font(cr, 11.0, false);
        for (i, l) in wrap(
            cr,
            tr!("Each hire gets an office upstairs."),
            LOBBY_W - 30.0,
            3,
        )
        .iter()
        .enumerate()
        {
            centered(cr, LOBBY_W / 2.0, y0 + 180.0 + i as f64 * 14.0, l, WOOD);
        }

        // Break room: those with nothing to do.
        let bx = LOBBY_W;
        rect(cr, bx, y0, BREAK_W, floor_y - y0, SAGE);
        rect(cr, bx, y0, 4.0, floor_y - y0, INK);
        font(cr, 15.0, true);
        centered(cr, bx + BREAK_W / 2.0, y0 + 30.0, tr!("Break room"), CREAM);
        // Coffee machine.
        fill_rounded(
            cr,
            bx + 16.0,
            floor_y - 120.0,
            44.0,
            120.0,
            6.0,
            rgb(0x4a3326),
        );
        fill_rounded(cr, bx + 22.0, floor_y - 108.0, 32.0, 26.0, 4.0, INK);
        set(cr, if (t * 1.3).sin() > 0.0 { RED } else { ORANGE });
        cr.arc(bx + 38.0, floor_y - 70.0, 4.0, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        rect(cr, bx + 30.0, floor_y - 40.0, 16.0, 14.0, CREAM);
        // Plant.
        rect(cr, bx + BREAK_W - 40.0, floor_y - 34.0, 26.0, 34.0, ORANGE);
        set(cr, rgb(0x5f7a2a));
        for (dx, dy, r) in [(-4.0, -50.0, 14.0), (8.0, -60.0, 12.0), (14.0, -44.0, 11.0)] {
            cr.arc(
                bx + BREAK_W - 27.0 + dx,
                floor_y + dy,
                r,
                0.0,
                std::f64::consts::TAU,
            );
            let _ = cr.fill();
        }
        self.draw_reserve(cr, bx + 62.0, y0 + 66.0);
        // Sofa, with up to three on it.
        let sofa_x = bx + 66.0;
        let sofa_w = BREAK_W - 112.0;
        let free: Vec<&Person> = people.iter().filter(|p| p.doing == Doing::Free).collect();
        fill_rounded(cr, sofa_x, floor_y - 74.0, sofa_w, 40.0, 10.0, ORANGE);
        let seat_y = floor_y - 34.0;
        for (i, p) in free.iter().take(3).enumerate() {
            let cx = sofa_x + sofa_w * (i as f64 + 0.5) / 3.0;
            character(cr, &p.look, &SOFA_BEHIND, cx, seat_y, 0.62, t, false);
            let hit = Hit::Person(p.slug.clone());
            self.hit(
                cx - 16.0,
                seat_y - 52.0,
                32.0,
                54.0,
                hit,
                tr!("{name}: free. Click to talk.", name = p.name.as_str()),
            );
        }
        fill_rounded(
            cr,
            sofa_x - 6.0,
            seat_y - 6.0,
            sofa_w + 12.0,
            26.0,
            8.0,
            RED,
        );
        rect(cr, sofa_x, seat_y + 20.0, 6.0, 12.0, WOOD);
        rect(cr, sofa_x + sofa_w - 6.0, seat_y + 20.0, 6.0, 12.0, WOOD);
        if free.len() > 3 {
            let more = format!("+{}", free.len() - 3);
            fill_rounded(
                cr,
                sofa_x + sofa_w - 18.0,
                seat_y - 90.0,
                34.0,
                22.0,
                11.0,
                CREAM,
            );
            font(cr, 12.0, true);
            centered(cr, sofa_x + sofa_w - 1.0, seat_y - 74.0, &more, INK);
        }
        if free.is_empty() {
            font(cr, 11.0, false);
            centered(
                cr,
                bx + BREAK_W / 2.0,
                y0 + 52.0,
                tr!("Everyone is at work"),
                CREAM,
            );
        }

        // The floor's offices.
        let first = floor * PER_FLOOR;
        let last_floor = floor + 1 == floors;
        for i in 0..PER_FLOOR {
            let x = LOBBY_W + BREAK_W + i as f64 * OFFICE_W;
            match people.get(first + i) {
                Some(p) => self.office(cr, x, y0, first + i, p, t),
                None => self.empty_office(cr, x, y0, last_floor),
            }
        }

        // Elevator.
        let lx = W - LIFT_W;
        rect(cr, lx, y0, LIFT_W, ROOM_H, rgb(0x4a3326));
        fill_rounded(
            cr,
            lx + 10.0,
            y0 + 70.0,
            LIFT_W - 20.0,
            floor_y - y0 - 70.0,
            4.0,
            rgb(0x8a6a4a),
        );
        rect(
            cr,
            lx + LIFT_W / 2.0 - 1.0,
            y0 + 70.0,
            2.0,
            floor_y - y0 - 70.0,
            INK,
        );
        fill_rounded(cr, lx + 14.0, y0 + 14.0, LIFT_W - 28.0, 26.0, 6.0, INK);
        font(cr, 15.0, true);
        centered(
            cr,
            lx + LIFT_W / 2.0,
            y0 + 33.0,
            &(floor + 1).to_string(),
            MUSTARD,
        );
        rect(cr, lx, floor_y, LIFT_W, FLOOR_H, WOOD);
        for (up, yy) in [(true, y0 + 160.0), (false, y0 + 220.0)] {
            let target = if up {
                (floor + 1 < floors).then_some(floor + 1)
            } else {
                floor.checked_sub(1)
            };
            let cx = lx + LIFT_W / 2.0;
            let on = target.is_some();
            let hov = target.is_some_and(|f| self.hovered(&Hit::Floor(f)));
            set(cr, INK);
            cr.arc(cx, yy, 20.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            set(
                cr,
                match (on, hov) {
                    (false, _) => WOOD_LIGHT,
                    (true, true) => MUSTARD,
                    (true, false) => ORANGE,
                },
            );
            let d = if up { -1.0 } else { 1.0 };
            cr.move_to(cx - 9.0, yy - 4.0 * d);
            cr.line_to(cx, yy + 6.0 * d);
            cr.line_to(cx + 9.0, yy - 4.0 * d);
            cr.close_path();
            let _ = cr.fill();
            if let Some(f) = target {
                self.hit(
                    cx - 22.0,
                    yy - 22.0,
                    44.0,
                    44.0,
                    Hit::Floor(f),
                    if up {
                        tr!("Up to floor {n}", n = f + 1)
                    } else {
                        tr!("Down to floor {n}", n = f + 1)
                    },
                );
            }
        }
    }

    fn office(&self, cr: &Context, x: f64, y0: f64, index: usize, p: &Person, t: f64) {
        let wall_hex = WALLS[index % WALLS.len()];
        let wall = rgb(wall_hex);
        let floor_y = y0 + ROOM_H - FLOOR_H;
        rect(cr, x, y0, OFFICE_W, ROOM_H, wall);
        rect(cr, x, y0, 4.0, ROOM_H, INK);
        rect(cr, x, y0 + 8.0, OFFICE_W, 6.0, CREAM);
        rect(cr, x, floor_y, OFFICE_W, FLOOR_H, WOOD);
        for k in 0..6 {
            rect(
                cr,
                x + 8.0 + k as f64 * 48.0,
                floor_y + 10.0,
                30.0,
                3.0,
                WOOD_LIGHT,
            );
        }

        // Name plate.
        let plate = Hit::Plate(p.slug.clone());
        let hov = self.hovered(&plate);
        fill_rounded(
            cr,
            x + 16.0,
            y0 + 24.0,
            150.0,
            48.0,
            6.0,
            if hov { CREAM } else { INK },
        );
        font(cr, 16.0, true);
        let name = fit(cr, &p.name, 132.0);
        text(
            cr,
            x + 26.0,
            y0 + 45.0,
            &name,
            if hov { INK } else { CREAM },
        );
        font(cr, 11.0, false);
        let role = fit(cr, &p.role, 132.0);
        text(
            cr,
            x + 26.0,
            y0 + 62.0,
            &role,
            if hov { WOOD } else { MUSTARD },
        );
        self.hit(
            x + 16.0,
            y0 + 24.0,
            150.0,
            48.0,
            plate,
            tr!(
                "{name}'s profile, folder and settings",
                name = p.name.as_str()
            ),
        );

        // Mission board.
        let board = Hit::Board(p.slug.clone());
        let bx = x + 178.0;
        let hov = self.hovered(&board);
        fill_rounded(cr, bx, y0 + 24.0, 96.0, 118.0, 4.0, WOOD_LIGHT);
        fill_rounded(
            cr,
            bx + 5.0,
            y0 + 29.0,
            86.0,
            108.0,
            3.0,
            if hov { rgb(0xe2bf8e) } else { rgb(0xc49a6c) },
        );
        match &p.mission {
            Some(m) => {
                fill_rounded(cr, bx + 12.0, y0 + 38.0, 72.0, 88.0, 2.0, CREAM);
                set(cr, RED);
                cr.arc(bx + 48.0, y0 + 40.0, 3.5, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                font(cr, 10.0, false);
                for (i, l) in wrap(cr, m, 64.0, 6).iter().enumerate() {
                    text(cr, bx + 16.0, y0 + 58.0 + i as f64 * 12.0, l, INK);
                }
            }
            None => {
                font(cr, 10.0, false);
                for (i, l) in wrap(cr, tr!("No mission. Click to give one."), 76.0, 4)
                    .iter()
                    .enumerate()
                {
                    centered(cr, bx + 48.0, y0 + 70.0 + i as f64 * 13.0, l, INK);
                }
            }
        }
        self.hit(
            bx,
            y0 + 24.0,
            96.0,
            118.0,
            board,
            tr!("Missions: give one, continue or close it").to_string(),
        );

        // The employee, behind the desk (unless in the break room).
        let desk_y = floor_y - 78.0;
        let cx = x + OFFICE_W / 2.0 - 6.0;
        if p.doing != Doing::Free {
            character(
                cr,
                &p.look,
                &[wall_hex],
                cx,
                desk_y + 6.0,
                1.0,
                t,
                p.doing == Doing::Working,
            );
            let me = Hit::Person(p.slug.clone());
            self.hit(
                cx - 26.0,
                desk_y - 80.0,
                52.0,
                84.0,
                me,
                match &p.talk {
                    Some(Talk::Asks(c)) => tr!(
                        "{name} asked {colleague} something and waits for the answer. Click to read.",
                        name = p.name.as_str(),
                        colleague = c.as_str()
                    ),
                    Some(Talk::Answers(c)) => tr!(
                        "{name} answers {colleague}. Click to read.",
                        name = p.name.as_str(),
                        colleague = c.as_str()
                    ),
                    None => tr!("Talk to {name}", name = p.name.as_str()),
                },
            );
            match p.doing {
                Doing::Waiting => bubble(cr, cx + 26.0, desk_y - 74.0, "?", RED, t),
                Doing::Done => bubble(cr, cx + 26.0, desk_y - 74.0, "!", TEAL, t),
                _ => {
                    if let Some(Talk::Asks(c) | Talk::Answers(c)) = &p.talk {
                        talk_bubble(cr, cx + 34.0, desk_y - 74.0, c, t);
                    }
                }
            }
        } else {
            set(cr, INK);
            font(cr, 11.0, false);
            centered(cr, cx, desk_y - 20.0, tr!("on a break"), INK);
        }

        // Interns (sub-agents) at the side table, on the left.
        if !p.interns.is_empty() {
            let tx = x + 14.0;
            let ty = desk_y - 92.0;
            fill_rounded(cr, tx, ty, 98.0, 8.0, 3.0, WOOD_LIGHT);
            rect(cr, tx + 6.0, ty + 8.0, 5.0, 26.0, WOOD_LIGHT);
            rect(cr, tx + 87.0, ty + 8.0, 5.0, 26.0, WOOD_LIGHT);
            for (k, what) in p.interns.iter().take(3).enumerate() {
                let ix = tx + 18.0 + k as f64 * 31.0;
                let intern = p.look.intern(k);
                character(
                    cr,
                    &intern,
                    &[wall_hex],
                    ix,
                    ty + 2.0,
                    0.5,
                    t + k as f64,
                    true,
                );
                // Badge.
                rect(cr, ix - 5.0, ty - 15.0, 10.0, 6.0, MUSTARD);
                self.hit(
                    ix - 12.0,
                    ty - 46.0,
                    24.0,
                    48.0,
                    Hit::Person(p.slug.clone()),
                    tr!(
                        "{name}'s intern (a sub-agent): {what}",
                        name = p.name.as_str(),
                        what = what.as_str()
                    ),
                );
            }
            if p.interns.len() > 3 {
                let more = format!("+{}", p.interns.len() - 3);
                fill_rounded(cr, tx + 70.0, ty - 64.0, 30.0, 18.0, 9.0, CREAM);
                font(cr, 11.0, true);
                centered(cr, tx + 85.0, ty - 51.0, &more, INK);
            }
            font(cr, 10.0, true);
            text(
                cr,
                tx,
                ty + 46.0,
                &tr!("{n} intern(s)", n = p.interns.len()),
                INK,
            );
        }

        // Desk.
        fill_rounded(cr, x + 22.0, desk_y, OFFICE_W - 44.0, 18.0, 4.0, WOOD_LIGHT);
        rect(
            cr,
            x + 34.0,
            desk_y + 18.0,
            12.0,
            floor_y - desk_y - 18.0,
            WOOD_LIGHT,
        );
        rect(
            cr,
            x + OFFICE_W - 46.0,
            desk_y + 18.0,
            12.0,
            floor_y - desk_y - 18.0,
            WOOD_LIGHT,
        );
        rect(cr, x + 22.0, desk_y + 18.0, OFFICE_W - 44.0, 4.0, WOOD);

        // Screen (the CLI).
        let screen = Hit::Screen(p.slug.clone());
        let sx = x + OFFICE_W - 112.0;
        let hov = self.hovered(&screen);
        fill_rounded(
            cr,
            sx,
            desk_y - 52.0,
            70.0,
            48.0,
            5.0,
            if hov { MUSTARD } else { CREAM },
        );
        let glow = match p.doing {
            Doing::Working => TEAL,
            Doing::Waiting => {
                if (t * 2.5).sin() > 0.0 {
                    RED
                } else {
                    ORANGE
                }
            }
            Doing::Done => SAGE,
            Doing::Free => INK,
        };
        fill_rounded(cr, sx + 6.0, desk_y - 46.0, SCREEN_W, SCREEN_H, 3.0, glow);
        let thumb = p
            .capture
            .as_deref()
            .filter(|_| p.doing == Doing::Working)
            .and_then(|c| self.thumb(c));
        if let Some(t) = thumb {
            // What they see in Studio: their last play test or camera view.
            cr.save().ok();
            cr.rectangle(sx + 6.0, desk_y - 46.0, SCREEN_W, SCREEN_H);
            cr.clip();
            cr.translate(sx + 6.0, desk_y - 46.0);
            cr.scale(0.5, 0.5);
            cr.set_source_surface(&t, 0.0, 0.0).ok();
            cr.paint().ok();
            cr.restore().ok();
        } else if p.doing == Doing::Working {
            set(cr, CREAM);
            for k in 0..3 {
                let len = 18.0 + ((t * 3.0 + k as f64).sin() + 1.0) * 12.0;
                rect(
                    cr,
                    sx + 11.0,
                    desk_y - 40.0 + k as f64 * 9.0,
                    len,
                    3.0,
                    CREAM,
                );
            }
        }
        rect(cr, sx + 30.0, desk_y - 4.0, 10.0, 4.0, CREAM);
        self.hit(
            sx,
            desk_y - 52.0,
            70.0,
            52.0,
            screen,
            tr!("{name}'s screen: the CLI, live", name = p.name.as_str()),
        );

        // Pile of reports.
        let reports = Hit::Reports(p.slug.clone());
        let fx = x + 36.0;
        let hov = self.hovered(&reports);
        let n = (p.unread + 2).min(6);
        for k in 0..n {
            let dx = if k % 2 == 0 { 0.0 } else { 3.0 };
            rect(
                cr,
                fx + dx,
                desk_y - 6.0 - k as f64 * 5.0,
                52.0,
                5.0,
                if hov {
                    MUSTARD
                } else if k % 2 == 0 {
                    CREAM
                } else {
                    rgb(0xe6d0a8)
                },
            );
            rect(
                cr,
                fx + dx,
                desk_y - 6.0 - k as f64 * 5.0,
                52.0,
                1.0,
                WOOD_LIGHT,
            );
        }
        if p.unread > 0 {
            set(cr, RED);
            let by = desk_y - 12.0 - n as f64 * 5.0;
            cr.arc(fx + 50.0, by, 10.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            font(cr, 11.0, true);
            centered(cr, fx + 50.0, by + 4.0, &p.unread.to_string(), CREAM);
        }
        self.hit(
            fx - 2.0,
            desk_y - 14.0 - n as f64 * 5.0,
            64.0,
            16.0 + n as f64 * 5.0,
            reports,
            if p.unread > 0 {
                tr!("{n} unread report(s)", n = p.unread)
            } else {
                tr!("Reports").to_string()
            },
        );
    }

    fn empty_office(&self, cr: &Context, x: f64, y0: f64, recruit: bool) {
        let floor_y = y0 + ROOM_H - FLOOR_H;
        rect(cr, x, y0, OFFICE_W, ROOM_H, rgb(0x6e5038));
        rect(cr, x, y0, 4.0, ROOM_H, INK);
        rect(cr, x, floor_y, OFFICE_W, FLOOR_H, WOOD);
        font(cr, 15.0, true);
        centered(
            cr,
            x + OFFICE_W / 2.0,
            y0 + 120.0,
            tr!("Free office"),
            CREAM,
        );
        if recruit {
            let hov = self.hovered(&Hit::Recruit);
            let bx = x + OFFICE_W / 2.0 - 70.0;
            fill_rounded(
                cr,
                bx,
                y0 + 150.0,
                140.0,
                40.0,
                20.0,
                if hov { ORANGE } else { RED },
            );
            font(cr, 14.0, true);
            centered(cr, x + OFFICE_W / 2.0, y0 + 175.0, tr!("Recruit +"), CREAM);
            self.hit(
                bx,
                y0 + 150.0,
                140.0,
                40.0,
                Hit::Recruit,
                tr!("Hire a new employee").to_string(),
            );
        }
    }
}
