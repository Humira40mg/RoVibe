//! The map of a game's memory, drawn: one round token per note (its emoji on the colour of its kind),
//! lines between linked notes. Click a token to read its note, drag it to move it, drag the background
//! to move the map, scroll to zoom. Nothing runs between two events: no timer, no animation.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{cairo, gdk, glib, pango};
use rovibe_core::notemap::{self, NoteMap};

use crate::theme::{TEXT_FONT, TITLE_FONT};

/// How far one can zoom, and the closest the map comes by itself.
const ZOOM: (f64, f64) = (0.12, 3.0);
const FIT_MAX: f64 = 1.25;
/// The farthest the map stays once a note is open.
const FOLLOW_MIN: f64 = 0.9;
/// Radius of a token at zoom 1, by importance.
const HUB_R: f64 = 40.0;
/// Room at the top of the widget for the legend above the map.
const LEGEND_H: f64 = 56.0;

/// The colour of a kind of note (also the `.rv-kind-*` classes of style.css).
pub fn kind_color(kind: Option<&str>) -> (f64, f64, f64) {
    let hex = |h: u32| {
        (
            f64::from(h >> 16 & 255) / 255.0,
            f64::from(h >> 8 & 255) / 255.0,
            f64::from(h & 255) / 255.0,
        )
    };
    hex(match kind.unwrap_or("note") {
        "system" => 0x2f8f89,
        "module" => 0x8b6a4c,
        "asset-set" => 0xb0568a,
        "decision" => 0xf2b33d,
        "lesson" => 0xd8452b,
        "update" => 0x7fa32c,
        "index" => 0xf3e3c3,
        "note" => 0x5b7fa6,
        _ => 0xe8622c, // the team's reports, missions…
    })
}

#[derive(Default)]
struct State {
    map: NoteMap,
    pos: Vec<(f64, f64)>,
    /// What is written under each point, and its emoji.
    names: Vec<String>,
    emojis: Vec<String>,
    /// Zoom and the map's point in the middle of the widget; `None`: the whole map fits.
    view: Option<(f64, f64, f64)>,
    /// The view was set to show the open note, not by the user: the whole map comes back with it closed.
    followed: bool,
    selected: Option<String>,
    hover: Option<usize>,
    /// Points that match the search; `None` without a search.
    found: Option<HashSet<String>>,
}

/// What a drag moves.
#[derive(Clone, Copy)]
enum Drag {
    Point(usize, (f64, f64)),
    Map(f64, f64, f64),
}

type OnPick = Rc<dyn Fn(Option<&str>)>;

pub struct NoteGraph {
    pub area: gtk::DrawingArea,
    state: RefCell<State>,
    drag: Cell<Option<Drag>>,
    /// Called with the path of the clicked note; `None` for the background.
    on_pick: RefCell<Option<OnPick>>,
}

fn radius(p: &notemap::Point) -> f64 {
    if p.hub {
        HUB_R
    } else if p.note.kind.as_deref() == Some("module") {
        18.0 + (p.degree as f64).sqrt() * 1.5
    } else {
        24.0 + (p.degree as f64).sqrt() * 2.5
    }
    .min(HUB_R)
}

impl NoteGraph {
    pub fn new() -> Rc<NoteGraph> {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_focusable(true);
        area.set_accessible_role(gtk::AccessibleRole::Img);
        area.update_property(&[gtk::accessible::Property::Label(tr!("Map of the memory"))]);
        let g = Rc::new(NoteGraph {
            area,
            state: RefCell::default(),
            drag: Cell::new(None),
            on_pick: RefCell::new(None),
        });
        let me = Rc::downgrade(&g);
        g.area.set_draw_func(move |a, cr, w, h| {
            if let Some(me) = me.upgrade() {
                me.draw(a, cr, w as f64, h as f64);
            }
        });

        let motion = gtk::EventControllerMotion::new();
        let me = Rc::downgrade(&g);
        motion.connect_motion(move |_, x, y| {
            if let Some(me) = me.upgrade() {
                me.set_hover(me.point_at(x, y));
            }
        });
        let me = Rc::downgrade(&g);
        motion.connect_leave(move |_| {
            if let Some(me) = me.upgrade() {
                me.set_hover(None);
            }
        });
        g.area.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let me = Rc::downgrade(&g);
        scroll.connect_scroll(move |c, _, dy| {
            let Some(me) = me.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let at = c
                .current_event()
                .and_then(|e| e.position())
                .and_then(|p| me.on_widget(p));
            me.zoom(1.15f64.powf(-dy), at);
            glib::Propagation::Stop
        });
        g.area.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        let me = Rc::downgrade(&g);
        drag.connect_drag_begin(move |_, x, y| {
            let Some(me) = me.upgrade() else { return };
            me.area.grab_focus();
            let (z, cx, cy) = me.view();
            me.drag.set(Some(match me.point_at(x, y) {
                Some(i) => Drag::Point(i, me.state.borrow().pos[i]),
                None => Drag::Map(z, cx, cy),
            }));
        });
        let me = Rc::downgrade(&g);
        drag.connect_drag_update(move |_, dx, dy| {
            let Some(me) = me.upgrade() else { return };
            if dx.hypot(dy) >= 4.0 {
                me.dragged(dx, dy);
            }
        });
        let me = Rc::downgrade(&g);
        drag.connect_drag_end(move |_, dx, dy| {
            let Some(me) = me.upgrade() else { return };
            let Some(d) = me.drag.take() else { return };
            if dx.hypot(dy) >= 4.0 {
                return;
            }
            let path = match d {
                Drag::Point(i, _) => {
                    let s = me.state.borrow();
                    s.map.points.get(i).map(|p| p.note.path.clone())
                }
                Drag::Map(..) => None,
            };
            let f = me.on_pick.borrow().clone();
            if let Some(f) = f {
                f(path.as_deref());
            }
        });
        g.area.add_controller(drag);
        g
    }

    pub fn connect_pick(&self, f: impl Fn(Option<&str>) + 'static) {
        *self.on_pick.borrow_mut() = Some(Rc::new(f));
    }

    /// Shows a map. Points already there keep their place; `fresh` (another game) starts over.
    pub fn set_map(&self, map: NoteMap, names: Vec<String>, emojis: Vec<String>, fresh: bool) {
        {
            let mut s = self.state.borrow_mut();
            if fresh || s.map.points != map.points || s.map.links != map.links {
                let known: HashMap<String, (f64, f64)> = if fresh {
                    HashMap::new()
                } else {
                    s.map
                        .points
                        .iter()
                        .zip(&s.pos)
                        .map(|(p, xy)| (p.note.path.clone(), *xy))
                        .collect()
                };
                s.pos = notemap::layout(&map, &known);
                s.map = map;
                s.hover = None;
                self.drag.set(None);
            }
            if fresh {
                s.view = None;
                s.followed = false;
            }
            s.names = names;
            s.emojis = emojis;
        }
        self.area.queue_draw();
    }

    /// Marks the open note, and brings it into sight. Call it before the note takes its place beside the
    /// map: the zoom stays what it was.
    pub fn select(&self, path: Option<&str>) {
        let (z, ..) = self.view();
        {
            let mut s = self.state.borrow_mut();
            s.selected = path.map(String::from);
            let at = s
                .selected
                .as_ref()
                .and_then(|p| s.map.points.iter().position(|x| x.note.path == *p))
                .map(|i| s.pos[i]);
            match at {
                Some((x, y)) if s.view.is_none() => {
                    s.view = Some((z.max(FOLLOW_MIN), x, y));
                    s.followed = true;
                }
                None if s.followed => {
                    s.view = None;
                    s.followed = false;
                }
                _ => {}
            }
        }
        self.reveal();
        self.area.queue_draw();
    }

    /// Only the points of the search stay lit.
    pub fn set_found(&self, found: Option<HashSet<String>>) {
        self.state.borrow_mut().found = found;
        self.area.queue_draw();
    }

    /// The whole map again.
    pub fn fit(&self) {
        {
            let mut s = self.state.borrow_mut();
            s.view = None;
            s.followed = false;
        }
        self.area.queue_draw();
    }

    fn size(&self) -> (f64, f64) {
        (
            f64::from(self.area.width()).max(1.0),
            f64::from(self.area.height()).max(1.0),
        )
    }

    /// Zoom and the map's point in the middle.
    fn view(&self) -> (f64, f64, f64) {
        let s = self.state.borrow();
        if let Some(v) = s.view {
            return v;
        }
        let (w, h) = self.size();
        let (mut x0, mut y0, mut x1, mut y1) = (0f64, 0f64, 0f64, 0f64);
        for (x, y) in &s.pos {
            (x0, x1) = (x0.min(*x), x1.max(*x));
            (y0, y1) = (y0.min(*y), y1.max(*y));
        }
        // Room for the tokens at the edge and the names under them.
        let z = ((w - 150.0) / (x1 - x0).max(1.0))
            .min((h - 120.0 - LEGEND_H) / (y1 - y0).max(1.0))
            .clamp(ZOOM.0, FIT_MAX);
        (
            z,
            (x0 + x1) / 2.0,
            (y0 + y1) / 2.0 + (8.0 - LEGEND_H / 2.0) / z,
        )
    }

    fn reveal(&self) {
        let (z, cx, cy) = self.view();
        let (w, h) = self.size();
        let mut s = self.state.borrow_mut();
        let Some(i) = s
            .selected
            .as_ref()
            .and_then(|p| s.map.points.iter().position(|x| x.note.path == *p))
        else {
            return;
        };
        if s.view.is_some() {
            let (x, y) = s.pos[i];
            let (sx, sy) = ((x - cx) * z + w / 2.0, (y - cy) * z + h / 2.0);
            if sx < 60.0 || sy < 60.0 || sx > w - 60.0 || sy > h - 60.0 {
                s.view = Some((z, x, y));
            }
        }
    }

    /// Zooms by `by` around a place of the widget (its middle by default).
    pub fn zoom(&self, by: f64, at: Option<(f64, f64)>) {
        let (z, cx, cy) = self.view();
        let (w, h) = self.size();
        let (ax, ay) = at.unwrap_or((w / 2.0, h / 2.0));
        let nz = (z * by).clamp(ZOOM.0, ZOOM.1);
        // What is under the pointer stays there.
        let (dx, dy) = (ax - w / 2.0, ay - h / 2.0);
        self.state.borrow_mut().view = Some((nz, cx + dx / z - dx / nz, cy + dy / z - dy / nz));
        self.area.queue_draw();
    }

    /// A place of the window's surface, on the widget.
    fn on_widget(&self, (x, y): (f64, f64)) -> Option<(f64, f64)> {
        let native = self.area.native()?;
        let (ox, oy) = native.surface_transform();
        let p = gtk::graphene::Point::new((x - ox) as f32, (y - oy) as f32);
        let p = native.compute_point(&self.area, &p)?;
        Some((f64::from(p.x()), f64::from(p.y())))
    }

    fn dragged(&self, dx: f64, dy: f64) {
        let (z, cx, cy) = self.view();
        match self.drag.get() {
            Some(Drag::Point(i, (x, y))) => {
                let mut s = self.state.borrow_mut();
                // The view stays still while a point moves, even at the edge of the map.
                s.view = Some((z, cx, cy));
                s.followed = false;
                if let Some(p) = s.pos.get_mut(i) {
                    *p = (x + dx / z, y + dy / z);
                }
            }
            Some(Drag::Map(z, x, y)) => {
                let mut s = self.state.borrow_mut();
                s.view = Some((z, x - dx / z, y - dy / z));
                s.followed = false;
            }
            None => return,
        }
        self.area.queue_draw();
    }

    fn set_hover(&self, i: Option<usize>) {
        if self.state.borrow().hover == i {
            return;
        }
        self.state.borrow_mut().hover = i;
        self.area
            .set_cursor_from_name(i.is_some().then_some("pointer"));
        self.area.queue_draw();
    }

    fn point_at(&self, x: f64, y: f64) -> Option<usize> {
        let (z, cx, cy) = self.view();
        let (w, h) = self.size();
        let s = self.state.borrow();
        s.pos
            .iter()
            .zip(&s.map.points)
            .enumerate()
            .map(|(i, ((px, py), p))| {
                let d = (x - w / 2.0 - (px - cx) * z).hypot(y - h / 2.0 - (py - cy) * z);
                (i, d - token(p, z))
            })
            .filter(|(_, d)| *d < 5.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    fn draw(&self, area: &gtk::DrawingArea, cr: &cairo::Context, w: f64, h: f64) {
        let (z, cx, cy) = self.view();
        let s = self.state.borrow();
        backdrop(cr, w, h, z, cx, cy);
        let at: Vec<(f64, f64)> = s
            .pos
            .iter()
            .map(|(x, y)| ((x - cx) * z + w / 2.0, (y - cy) * z + h / 2.0))
            .collect();
        let selected = s
            .selected
            .as_ref()
            .and_then(|p| s.map.points.iter().position(|x| x.note.path == *p));
        // The point being looked at and its neighbours stay lit, the rest steps back.
        let focus = s.hover.or(selected);
        let near: HashSet<usize> = focus
            .map(|f| {
                s.map
                    .links
                    .iter()
                    .filter_map(|(a, b)| match (*a == f, *b == f) {
                        (true, _) => Some(*b),
                        (_, true) => Some(*a),
                        _ => None,
                    })
                    .chain([f])
                    .collect()
            })
            .unwrap_or_default();
        let lit = |i: usize| match &s.found {
            Some(found) if s.hover.is_none() => {
                found.contains(&s.map.points[i].note.path) || Some(i) == selected
            }
            _ => focus.is_none() || near.contains(&i),
        };

        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_dash(&[1.0, 7.0], 0.0);
        cr.set_line_width(1.6);
        cr.set_source_rgba(1.0, 0.96, 0.88, 0.22);
        for (a, b) in &s.map.ties {
            line(cr, at[*a], at[*b]);
        }
        let _ = cr.stroke();
        cr.set_dash(&[], 0.0);
        for (a, b) in &s.map.links {
            let of_focus = focus.is_some_and(|f| *a == f || *b == f);
            let (r, g, bl) = if of_focus {
                (0.95, 0.70, 0.24)
            } else {
                (1.0, 0.96, 0.88)
            };
            let alpha = match (of_focus, focus.is_some() || s.found.is_some()) {
                (true, _) => 0.95,
                (_, true) => 0.10,
                _ => 0.34,
            };
            cr.set_source_rgba(r, g, bl, alpha);
            cr.set_line_width(if of_focus { 2.6 } else { 1.6 });
            line(cr, at[*a], at[*b]);
            let _ = cr.stroke();
        }

        let ctx = area.pango_context();
        let seen = |i: usize, m: f64| {
            let (x, y) = at[i];
            x > -m && y > -m && x < w + m && y < h + m
        };
        for (i, p) in s.map.points.iter().enumerate() {
            if !seen(i, 60.0) {
                continue;
            }
            let (x, y) = at[i];
            let r = token(p, z) * if s.hover == Some(i) { 1.12 } else { 1.0 };
            let on = lit(i);
            if !on {
                cr.push_group();
            }
            let _ = cr.save();
            cr.translate(x, y);
            disc(
                cr,
                r,
                kind_color(p.note.kind.as_deref()),
                selected == Some(i),
            );
            if r >= 7.0 {
                emoji(cr, &ctx, &s.emojis[i], r);
            }
            let _ = cr.restore();
            if !on {
                let _ = cr.pop_group_to_source();
                let _ = cr.paint_with_alpha(0.38);
            }
        }
        self.names(cr, &ctx, &s, &at, z, (w, h), &lit, focus);
    }

    /// The names under the points, the ones that matter first; a name that would cover another one or a
    /// point waits for a closer look (zoom, or the pointer on it).
    #[allow(clippy::too_many_arguments)]
    fn names(
        &self,
        cr: &cairo::Context,
        ctx: &pango::Context,
        s: &State,
        at: &[(f64, f64)],
        z: f64,
        (w, h): (f64, f64),
        lit: &dyn Fn(usize) -> bool,
        focus: Option<usize>,
    ) {
        let mut order: Vec<usize> = (0..at.len())
            .filter(|i| {
                let (x, y) = at[*i];
                x > -40.0 && y > -40.0 && x < w + 40.0 && y < h + 40.0
            })
            .collect();
        order.sort_by_key(|i| {
            let p = &s.map.points[*i];
            (
                focus != Some(*i),
                !lit(*i),
                !p.hub,
                p.note.kind.as_deref() == Some("module"),
                std::cmp::Reverse(p.degree),
            )
        });
        let tokens: Vec<(f64, f64, f64)> = at
            .iter()
            .zip(&s.map.points)
            .map(|((x, y), p)| (*x, *y, token(p, z)))
            .collect();
        let some_dark = focus.is_some() || s.found.is_some();
        let mut taken: Vec<(f64, f64, f64, f64)> = vec![];
        for i in order {
            if some_dark && !lit(i) {
                continue;
            }
            let (x, y) = at[i];
            let p = &s.map.points[i];
            let l = pango::Layout::new(ctx);
            let mut font =
                pango::FontDescription::from_string(if p.hub { TITLE_FONT } else { TEXT_FONT });
            font.set_weight(if p.hub {
                pango::Weight::Heavy
            } else {
                pango::Weight::Bold
            });
            let px = if p.hub {
                16.0
            } else {
                (12.5 * z).clamp(11.5, 15.0)
            };
            font.set_absolute_size(px * f64::from(pango::SCALE));
            l.set_font_description(Some(&font));
            l.set_text(&s.names[i]);
            l.set_alignment(pango::Alignment::Center);
            l.set_wrap(pango::WrapMode::WordChar);
            l.set_ellipsize(pango::EllipsizeMode::End);
            l.set_width(130 * pango::SCALE);
            l.set_height(-2);
            let (_, ink) = l.pixel_extents();
            let (tw, th) = (f64::from(ink.width()), f64::from(ink.height()));
            let r = tokens[i].2;
            let (bw, bh) = (tw + 12.0, th + 3.0);
            // Under the point, else above it, else beside it.
            let places = [
                (x - bw / 2.0, y + r + 5.0),
                (x - bw / 2.0, y - r - 5.0 - bh),
                (x + r + 5.0, y - bh / 2.0),
                (x - r - 5.0 - bw, y - bh / 2.0),
            ]
            .map(|(l, t)| (l, t, l + bw, t + bh));
            let free = |b: &(f64, f64, f64, f64)| {
                !taken
                    .iter()
                    .any(|t| b.0 < t.2 && t.0 < b.2 && b.1 < t.3 && t.1 < b.3)
                    && !tokens.iter().enumerate().any(|(j, (tx, ty, tr))| {
                        let (nx, ny) = (tx.clamp(b.0, b.2), ty.clamp(b.1, b.3));
                        j != i && (!some_dark || lit(j)) && (tx - nx).hypot(ty - ny) < tr - 1.0
                    })
            };
            let b = match places.into_iter().find(free) {
                Some(b) => b,
                // The name being looked at always shows, whole.
                None if focus == Some(i) => {
                    let b = places[0];
                    let push = (4.0 - b.0).max(0.0) - (b.2 - w + 4.0).max(0.0);
                    (b.0 + push, b.1, b.2 + push, b.3)
                }
                None => continue,
            };
            taken.push(b);
            let mid = (b.0 + b.2) / 2.0;
            round(cr, b.0, b.1, b.2 - b.0, b.3 - b.1, 8.0);
            if focus == Some(i) {
                cr.set_source_rgb(0.95, 0.70, 0.24);
            } else {
                cr.set_source_rgba(0.07, 0.04, 0.02, 0.82);
            }
            let _ = cr.fill();
            if focus == Some(i) {
                cr.set_source_rgb(0.12, 0.07, 0.03);
            } else {
                cr.set_source_rgb(1.0, 1.0, 1.0);
            }
            cr.move_to(mid - 65.0, b.1 + 1.0);
            pangocairo::functions::show_layout(cr, &l);
        }
    }
}

/// Radius of a point on the screen: smaller from afar, but never a speck.
fn token(p: &notemap::Point, z: f64) -> f64 {
    let r = radius(p);
    (r * z.powf(0.8)).clamp(if p.hub { 16.0 } else { 7.0 }, r * 1.6)
}

fn line(cr: &cairo::Context, a: (f64, f64), b: (f64, f64)) {
    cr.move_to(a.0, a.1);
    cr.line_to(b.0, b.1);
}

fn round(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::FRAC_PI_2;
    let r = r.min(h / 2.0).min(w / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, 2.0 * FRAC_PI_2);
    cr.arc(x + r, y + r, r, 2.0 * FRAC_PI_2, 3.0 * FRAC_PI_2);
    cr.close_path();
}

/// Near black, lighter in the middle, with a grid of dots that moves with the map.
fn backdrop(cr: &cairo::Context, w: f64, h: f64, z: f64, cx: f64, cy: f64) {
    let g = cairo::RadialGradient::new(w / 2.0, h / 2.0, 0.0, w / 2.0, h / 2.0, w.max(h) * 0.65);
    g.add_color_stop_rgb(0.0, 0.135, 0.085, 0.052);
    g.add_color_stop_rgb(1.0, 0.070, 0.042, 0.025);
    let _ = cr.set_source(&g);
    let _ = cr.paint();
    let mut step = 40.0 * z;
    while step < 24.0 {
        step *= 2.0;
    }
    cr.set_source_rgba(1.0, 0.92, 0.78, 0.07);
    let start = |half: f64, c: f64| (half - c * z).rem_euclid(step);
    let mut y = start(h / 2.0, cy);
    while y < h {
        let mut x = start(w / 2.0, cx);
        while x < w {
            cr.rectangle(x - 1.0, y - 1.0, 2.0, 2.0);
            x += step;
        }
        y += step;
    }
    let _ = cr.fill();
}

/// A token: a plain disc with a darker lip, like the app's buttons, on its shadow.
fn disc(cr: &cairo::Context, r: f64, (cr_, cg, cb): (f64, f64, f64), selected: bool) {
    use std::f64::consts::TAU;
    let lip = (r * 0.12).max(1.5);
    if selected {
        cr.arc(0.0, 0.0, r + 9.0, 0.0, TAU);
        cr.set_source_rgba(0.95, 0.70, 0.24, 0.28);
        let _ = cr.fill();
        cr.arc(0.0, 0.0, r + 4.5, 0.0, TAU);
        cr.set_source_rgb(0.95, 0.70, 0.24);
        let _ = cr.fill();
        cr.arc(0.0, 0.0, r + 1.8, 0.0, TAU);
        cr.set_source_rgb(0.09, 0.05, 0.03);
        let _ = cr.fill();
    } else {
        cr.arc(0.0, lip * 1.6, r + 1.0, 0.0, TAU);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.45);
        let _ = cr.fill();
    }
    cr.arc(0.0, 0.0, r, 0.0, TAU);
    cr.set_source_rgb(cr_ * 0.66, cg * 0.66, cb * 0.66);
    let _ = cr.fill();
    let _ = cr.save();
    cr.arc(0.0, 0.0, r, 0.0, TAU);
    cr.clip();
    cr.arc(0.0, -lip, r, 0.0, TAU);
    cr.set_source_rgb(cr_, cg, cb);
    let _ = cr.fill();
    let _ = cr.restore();
}

fn emoji(cr: &cairo::Context, ctx: &pango::Context, e: &str, r: f64) {
    let l = pango::Layout::new(ctx);
    let mut font = pango::FontDescription::from_string("Noto Color Emoji");
    font.set_absolute_size(r * 1.02 * f64::from(pango::SCALE));
    l.set_font_description(Some(&font));
    l.set_text(e);
    let (_, b) = l.pixel_extents();
    cr.move_to(
        -f64::from(b.width()) / 2.0 - f64::from(b.x()),
        -f64::from(b.height()) / 2.0 - f64::from(b.y()) - r * 0.06,
    );
    // Drawn in white when the font has no colours.
    cr.set_source_rgb(1.0, 1.0, 1.0);
    pangocairo::functions::show_layout(cr, &l);
}

/// The colours of [`kind_color`] as a style sheet: `.rv-kind-<kind>` for badges and chips.
pub fn kinds_css() -> String {
    let mut s = String::new();
    for k in rovibe_core::memory::KINDS {
        let (r, g, b) = kind_color(Some(k));
        let rgba = gdk::RGBA::new(r as f32, g as f32, b as f32, 1.0);
        let light = 0.3 * r + 0.59 * g + 0.11 * b > 0.6;
        let ink = if light { "#1d120b" } else { "#ffffff" };
        s.push_str(&format!(
            ".rv-kind-{k} {{ background-color: {rgba}; color: {ink}; }}\n"
        ));
    }
    s
}
