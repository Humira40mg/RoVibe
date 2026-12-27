//! "Léa wants to run a test with 2 players": the question an agent asks before a multiplayer test (core
//! `asks.rs`), over whatever the user is doing.
//!
//! It must be seen without disturbing: on X11 the window is override-redirect, so the window manager neither
//! manages nor focuses it. It shows on every desktop and over full-screen windows, the keyboard stays where
//! it was, and a click on its buttons does not move it either. It can be dragged away while the user closes
//! their applications, and goes as soon as the question is answered, here or on Discord.
//!
//! Elsewhere (Wayland), an application cannot do that: an ordinary window opens.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gdkx11::x11::xlib;
use gtk::{gdk, gio, glib};
use rovibe_core::asks::{self, Ask, By, State};
use rovibe_core::paths::Paths;

use crate::dialogs::Shared;

const WIDTH: i32 = 420;
/// Distance to the screen's edges.
const MARGIN: i32 = 24;

pub struct AskPopup {
    ctx: Shared,
    shown: RefCell<Option<Shown>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
}

struct Shown {
    ask: Ask,
    state: State,
    window: gtk::Window,
    x: Option<XWindow>,
    message: gtk::Label,
    buttons: gtk::Box,
    allow: gtk::Button,
    refuse: gtk::Button,
}

/// Watches the questions for as long as RoVibe's window lives.
pub fn install(ctx: &Shared) -> Rc<AskPopup> {
    let me = Rc::new(AskPopup {
        ctx: ctx.clone(),
        shown: RefCell::default(),
        monitor: RefCell::default(),
    });
    let dir = asks::dir(&me.paths());
    // The folder must exist to be watched (inotify, no polling).
    let _ = std::fs::create_dir_all(&dir);
    match gio::File::for_path(&dir)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
    {
        Ok(m) => {
            let weak = Rc::downgrade(&me);
            m.connect_changed(move |_, _, _, _| {
                if let Some(me) = weak.upgrade() {
                    me.refresh();
                }
            });
            *me.monitor.borrow_mut() = Some(m);
        }
        Err(e) => eprintln!("rovibe-app: watching the agents' questions: {e}"),
    }
    me.refresh();
    me
}

impl AskPopup {
    fn paths(&self) -> Paths {
        self.ctx.borrow().paths.clone()
    }

    /// The RoVibe window closes: the question goes with it (Discord's bot too).
    pub fn close(&self) {
        if let Some(s) = self.shown.borrow_mut().take() {
            s.window.destroy();
        }
    }

    /// Follows the question on screen, then shows the next one.
    fn refresh(self: &Rc<Self>) {
        let paths = self.paths();
        let current = self
            .shown
            .borrow()
            .as_ref()
            .map(|s| (asks::state(&paths, &s.ask), s.state.clone()));
        let next = asks::open(&paths).into_iter().next();
        match current {
            Some((State::Open, _)) => return,
            // A failure the user has not closed does not hide the next question.
            Some((State::Failed(_), State::Failed(_))) if next.is_some() => self.close(),
            Some((now @ (State::Allowed(_) | State::Failed(_)), before)) => {
                if now != before {
                    self.follow(now);
                }
                return;
            }
            Some(_) => self.close(),
            None => {}
        }
        if let Some(a) = next {
            self.show(a);
        }
    }

    /// Allowed: the buttons go while the test starts. It could not start: say why, until it is closed.
    fn follow(&self, now: State) {
        let mut shown = self.shown.borrow_mut();
        let Some(s) = shown.as_mut() else { return };
        let lang = rovibe_core::i18n::language();
        s.message.set_text(&asks::state_text(&now, lang));
        s.allow.set_visible(false);
        let failed = matches!(now, State::Failed(_));
        s.buttons.set_visible(failed);
        if failed {
            s.refuse.set_label(tr!("Close"));
        }
        s.state = now;
    }

    fn answer(self: &Rc<Self>, allow: bool) {
        let (id, failed) = match self.shown.borrow().as_ref() {
            Some(s) => (s.ask.id.clone(), matches!(s.state, State::Failed(_))),
            None => return,
        };
        if failed {
            self.close();
        } else if let Err(e) = asks::answer(&self.paths(), &id, allow, By::Window) {
            eprintln!("rovibe-app: answering an agent: {e:#}");
        }
        self.refresh();
    }

    fn show(self: &Rc<Self>, ask: Ask) {
        let lang = rovibe_core::i18n::language();
        let label = |text: &str, class: &str| {
            let l = gtk::Label::builder()
                .label(text)
                .wrap(true)
                .xalign(0.0)
                .max_width_chars(48)
                .build();
            l.add_css_class(class);
            l
        };
        let title = label(&asks::title(&ask, lang), "title-3");
        let game = label(&ask.game, "rv-ask-game");
        let until = glib::DateTime::from_unix_local(ask.until)
            .and_then(|d| d.format("%H:%M"))
            .map(|s| s.to_string())
            .unwrap_or_default();
        let message = label(&asks::details(lang, &until), "rv-ask-text");
        let refuse = gtk::Button::with_label(&asks::refuse_label(lang));
        let allow = gtk::Button::with_label(&asks::allow_label(lang));
        allow.add_css_class("suggested-action");
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::End);
        buttons.set_margin_top(6);
        buttons.append(&refuse);
        buttons.append(&allow);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.add_css_class("rv-ask");
        content.append(&title);
        content.append(&game);
        if !ask.why.is_empty() {
            content.append(&label(&ask.why, "rv-ask-why"));
        }
        content.append(&message);
        content.append(&buttons);

        // Not one of the application's windows: it neither keeps RoVibe open nor is raised in its place.
        let window = gtk::Window::builder()
            .title("RoVibe")
            .decorated(false)
            .resizable(false)
            .default_width(WIDTH)
            .child(&content)
            .build();
        content.set_size_request(WIDTH, -1);
        for (b, yes) in [(&refuse, false), (&allow, true)] {
            let me = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    // Not from inside the button's own signal: the window may go.
                    glib::idle_add_local_once(move || me.answer(yes));
                }
            });
        }
        let me = Rc::downgrade(self);
        window.connect_close_request(move |_| {
            // Closed by a window manager (Wayland): the question stays open on Discord until its time.
            if let Some(me) = me.upgrade() {
                glib::idle_add_local_once(move || drop(me.shown.borrow_mut().take()));
            }
            glib::Propagation::Proceed
        });
        WidgetExt::realize(&window);
        let x = XWindow::of(&window);
        if let Some(x) = &x {
            x.unmanaged();
            x.keep_in_corner(&window);
            x.drag_with(&content);
        }
        window.set_visible(true);
        asks::mark_shown(&self.paths(), &ask.id);
        *self.shown.borrow_mut() = Some(Shown {
            ask,
            state: State::Open,
            window,
            x,
            message,
            buttons,
            allow,
            refuse,
        });
        // While it shows: stay above windows raised meanwhile, and notice the time running out or the
        // agent stopping, which change no file.
        let me = Rc::downgrade(self);
        let id = self.shown.borrow().as_ref().map(|s| s.ask.id.clone());
        glib::timeout_add_local(Duration::from_secs(1), move || {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            me.refresh();
            match me.shown.borrow().as_ref() {
                Some(s) if Some(&s.ask.id) == id.as_ref() => {
                    if let Some(x) = &s.x {
                        x.raise();
                    }
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            }
        });
    }
}

/// The window on the X server, for what GTK 4 leaves to the window manager.
#[derive(Clone)]
struct XWindow {
    x: Rc<xlib::Xlib>,
    display: gdkx11::X11Display,
    xid: xlib::Window,
}

impl XWindow {
    /// `None` outside X11.
    fn of(w: &gtk::Window) -> Option<XWindow> {
        let surface = w.surface()?.downcast::<gdkx11::X11Surface>().ok()?;
        let display = surface.display().downcast::<gdkx11::X11Display>().ok()?;
        Some(XWindow {
            x: Rc::new(xlib::Xlib::open().ok()?),
            xid: surface.xid(),
            display,
        })
    }

    fn raw(&self) -> *mut xlib::Display {
        // SAFETY: GDK's own connection, open as long as `self.display`.
        unsafe { self.display.xdisplay() }
    }

    /// Out of the window manager's hands (before the window is mapped).
    fn unmanaged(&self) {
        // SAFETY: our own window on GDK's connection; the zeroed fields are not read (mask).
        unsafe {
            let mut a: xlib::XSetWindowAttributes = std::mem::zeroed();
            a.override_redirect = xlib::True;
            (self.x.XChangeWindowAttributes)(
                self.raw(),
                self.xid,
                xlib::CWOverrideRedirect,
                &mut a,
            );
        }
    }

    fn raise(&self) {
        // SAFETY: as above.
        unsafe {
            (self.x.XRaiseWindow)(self.raw(), self.xid);
            (self.x.XFlush)(self.raw());
        }
    }

    fn move_to(&self, (x, y): (i32, i32)) {
        // SAFETY: as above.
        unsafe {
            (self.x.XMoveWindow)(self.raw(), self.xid, x, y);
            (self.x.XFlush)(self.raw());
        }
    }

    /// The pointer on the whole screen, and in this window (device pixels).
    fn pointer(&self) -> ((i32, i32), (i32, i32)) {
        let (mut root, mut child) = (0, 0);
        let (mut rx, mut ry, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0);
        // SAFETY: as above; the out pointers are valid.
        unsafe {
            (self.x.XQueryPointer)(
                self.raw(),
                self.xid,
                &mut root,
                &mut child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            );
        }
        ((rx, ry), (wx, wy))
    }

    /// Top right of the screen the pointer is on, once the window's size is known.
    fn keep_in_corner(&self, window: &gtk::Window) {
        let Some(surface) = window.surface() else {
            return;
        };
        let me = self.clone();
        let placed = Cell::new(false);
        surface.connect_layout(move |s, w, _| {
            if w <= 1 || placed.replace(true) {
                return;
            }
            let scale = s.scale_factor();
            let ((px, py), _) = me.pointer();
            let monitors = me.display.monitors();
            let screens: Vec<gdk::Rectangle> = (0..monitors.n_items())
                .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
                .map(|m| m.geometry())
                .collect();
            let screen = screens
                .iter()
                .find(|r| r.contains_point(px / scale, py / scale))
                .or(screens.first());
            if let Some(r) = screen {
                me.move_to((
                    (r.x() + r.width() - w - MARGIN) * scale,
                    (r.y() + MARGIN) * scale,
                ));
            }
        });
    }

    /// The window follows a drag anywhere on it but its buttons.
    fn drag_with(&self, content: &gtk::Box) {
        let g = gtk::GestureDrag::new();
        let grabbed = Rc::new(Cell::new((0, 0)));
        let (me, at) = (self.clone(), grabbed.clone());
        g.connect_drag_begin(move |_, _, _| at.set(me.pointer().1));
        let me = self.clone();
        g.connect_drag_update(move |_, _, _| {
            let ((x, y), _) = me.pointer();
            let (gx, gy) = grabbed.get();
            me.move_to((x - gx, y - gy));
        });
        content.add_controller(g);
    }
}
