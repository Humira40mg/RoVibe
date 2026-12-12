//! "Blender" page: RoVibe's shared headless Blender (docs/BLENDER.md). Shows whether it runs and its
//! memory, every scene that has renders (one per agent, `library` for the window's own previews), the
//! latest render large with its history, and renders new views (named views or an orbit) on demand.
//! Library models open here from the Assets page ("View in 3D"). It polls only while visible.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::blender::{self, LIBRARY_SCENE};

use crate::assets_page::load_texture;
use crate::dialogs::Shared;

const ENGINES: [&str; 3] = ["eevee", "workbench", "cycles"];
const VIEW_BUTTONS: [(&str, &str); 6] = [
    ("iso", tr_noop!("Iso")),
    ("front", tr_noop!("Front")),
    ("right", tr_noop!("Right")),
    ("back", tr_noop!("Back")),
    ("left", tr_noop!("Left")),
    ("top", tr_noop!("Top")),
];
const THUMB: u32 = 128;

pub struct BlenderPage {
    pub root: gtk::Widget,
    ctx: Shared,
    toast: Rc<dyn Fn(&str)>,
    status: gtk::Label,
    start_stop: gtk::Button,
    autostart: gtk::Switch,
    engine: gtk::DropDown,
    banner: adw::Banner,
    scenes: gtk::ListBox,
    picture: gtk::Picture,
    empty: adw::StatusPage,
    view_stack: gtk::Stack,
    caption: gtk::Label,
    spinner: gtk::Spinner,
    history: gtk::Box,
    /// View buttons; a flow box so they wrap in a narrow (tiled) window.
    controls: gtk::FlowBox,
    /// Scene folders listed (name, newest render), to rebuild the list only when it changed.
    listed: RefCell<Vec<(String, SystemTime)>>,
    /// Selected scene folder, and the render shown.
    scene: RefCell<Option<String>>,
    shown: RefCell<Option<PathBuf>>,
    /// Renders of the selected scene listed in the history strip.
    history_sig: RefCell<Vec<PathBuf>>,
    /// Real scene names Blender reported (folders are `safe_name`s of them).
    live_scenes: RefCell<Vec<String>>,
    running: Cell<bool>,
    yaw: Cell<f64>,
    busy: Cell<bool>,
    polling: Cell<bool>,
    /// The library model last viewed, to bring it back after Blender restarted.
    library_file: RefCell<Option<PathBuf>>,
    filling: Cell<bool>,
}

impl BlenderPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<BlenderPage> {
        let status = gtk::Label::new(Some("…"));
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_wrap(true);
        status.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        let start_stop = gtk::Button::with_label(tr!("Start"));
        let autostart = gtk::Switch::new();
        autostart.set_valign(gtk::Align::Center);
        autostart.set_active(ctx.borrow().config.blender.autostart);
        let auto_label = gtk::Label::new(Some(tr!("Start with RoVibe")));
        auto_label.add_css_class("dim-label");
        let engine = gtk::DropDown::from_strings(&ENGINES);
        engine.set_tooltip_text(Some(tr!(
            "Render engine for renders made here (eevee: real lighting, quick on a GPU; workbench: \
             flat and fastest; cycles: slow)"
        )));
        let current = ctx.borrow().config.blender.engine.clone();
        engine.set_selected(ENGINES.iter().position(|e| *e == current).unwrap_or(0) as u32);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        top.set_margin_start(12);
        top.set_margin_end(12);
        top.set_margin_top(8);
        top.set_margin_bottom(8);
        top.append(&status);
        top.append(&engine);
        top.append(&auto_label);
        top.append(&autostart);
        top.append(&start_stop);

        let banner = adw::Banner::new("");

        let scenes = gtk::ListBox::new();
        scenes.add_css_class("navigation-sidebar");
        let scenes_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&scenes)
            .build();
        let scenes_title = gtk::Label::new(Some(tr!("Scenes")));
        scenes_title.add_css_class("heading");
        scenes_title.set_xalign(0.0);
        scenes_title.set_margin_start(12);
        scenes_title.set_margin_top(6);
        let left = gtk::Box::new(gtk::Orientation::Vertical, 4);
        left.set_size_request(150, -1);
        left.append(&scenes_title);
        left.append(&scenes_scroll);

        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        let empty = adw::StatusPage::builder()
            .icon_name("applications-graphics-symbolic")
            .title(tr!("Nothing rendered yet"))
            .description(tr!(
                "Agents render what they build here (blender_render), and library models open here \
                 from the Assets page (View in 3D). Pick a scene on the left."
            ))
            .vexpand(true)
            .build();
        let view_stack = gtk::Stack::new();
        view_stack.add_named(&empty, Some("empty"));
        view_stack.add_named(&picture, Some("picture"));
        let spinner = gtk::Spinner::new();
        spinner.set_halign(gtk::Align::End);
        spinner.set_valign(gtk::Align::Start);
        spinner.set_margin_top(12);
        spinner.set_margin_end(12);
        spinner.set_size_request(32, 32);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&view_stack));
        overlay.add_overlay(&spinner);

        let caption = gtk::Label::new(None);
        caption.add_css_class("dim-label");
        caption.set_xalign(0.0);
        caption.set_ellipsize(gtk::pango::EllipsizeMode::Middle);

        let controls = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .max_children_per_line(12)
            .min_children_per_line(3)
            .column_spacing(4)
            .row_spacing(4)
            .halign(gtk::Align::Center)
            .build();

        let history = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let history_scroll = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(THUMB as i32 / 2 + 24)
            .child(&history)
            .build();

        let right = gtk::Box::new(gtk::Orientation::Vertical, 6);
        right.set_margin_start(6);
        right.set_margin_end(12);
        right.set_margin_bottom(8);
        right.append(&overlay);
        right.append(&caption);
        right.append(&controls);
        right.append(&history_scroll);

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_start_child(Some(&left));
        paned.set_end_child(Some(&right));
        paned.set_resize_start_child(false);
        paned.set_shrink_start_child(false);
        paned.set_vexpand(true);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&top);
        root.append(&banner);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&paned);

        let page = Rc::new(BlenderPage {
            root: root.upcast(),
            ctx,
            toast,
            status,
            start_stop,
            autostart,
            engine,
            banner,
            scenes,
            picture,
            empty,
            view_stack,
            caption,
            spinner,
            history,
            controls,
            listed: RefCell::new(vec![]),
            scene: RefCell::new(None),
            shown: RefCell::new(None),
            history_sig: RefCell::new(vec![]),
            live_scenes: RefCell::new(vec![]),
            running: Cell::new(false),
            yaw: Cell::new(-45.0),
            busy: Cell::new(false),
            polling: Cell::new(false),
            library_file: RefCell::new(None),
            filling: Cell::new(false),
        });
        page.build_controls();
        page.connect();
        page.check_program();
        page
    }

    fn cfg_paths(&self) -> (rovibe_core::Config, rovibe_core::Paths) {
        let c = self.ctx.borrow();
        (c.config.clone(), c.paths.clone())
    }

    fn check_program(&self) {
        let prog = self.ctx.borrow().config.assets.blender.clone();
        if rovibe_core::util::find_program(&prog).is_none() {
            self.banner.set_title(&tr!("Blender not found (« {prog} »): install Blender, or set [assets] blender in config.toml", prog));
            self.banner.set_revealed(true);
        } else {
            self.banner.set_revealed(false);
        }
    }

    fn build_controls(self: &Rc<Self>) {
        for (view, label) in VIEW_BUTTONS {
            let b = gtk::Button::with_label(rovibe_core::i18n::tr(label));
            let me = self.clone();
            b.connect_clicked(move |_| {
                me.yaw.set(match view {
                    "front" => 0.0,
                    "right" => 90.0,
                    "back" => 180.0,
                    "left" => -90.0,
                    _ => -45.0,
                });
                me.render(vec![view.to_string()], None);
            });
            self.controls.insert(&b, -1);
        }
        for (icon, step, tip) in [
            ("object-rotate-left-symbolic", -45.0, tr!("Orbit 45° left")),
            ("object-rotate-right-symbolic", 45.0, tr!("Orbit 45° right")),
        ] {
            let b = gtk::Button::from_icon_name(icon);
            b.set_tooltip_text(Some(tip));
            let me = self.clone();
            b.connect_clicked(move |_| {
                let y = (me.yaw.get() + step + 540.0) % 360.0 - 180.0;
                me.yaw.set(y);
                me.render(vec![], Some((y, 25.0)));
            });
            self.controls.insert(&b, -1);
        }
        let again = gtk::Button::with_label(tr!("Render"));
        again.set_tooltip_text(Some(tr!(
            "Render the scene again from the same view (after an agent changed it)"
        )));
        again.add_css_class("suggested-action");
        let me = self.clone();
        again.connect_clicked(move |_| {
            let view = me
                .shown
                .borrow()
                .as_deref()
                .and_then(view_of)
                .unwrap_or_else(|| "iso".into());
            if blender::VIEWS.contains(&view.as_str()) || view == "camera" {
                me.render(vec![view], None);
            } else {
                me.render(vec![], Some((me.yaw.get(), 25.0)));
            }
        });
        self.controls.insert(&again, -1);
    }

    fn connect(self: &Rc<Self>) {
        let me = self.clone();
        self.scenes.connect_row_selected(move |_, row| {
            if me.filling.get() {
                return;
            }
            let Some(name) = row.map(|r| r.widget_name().to_string()) else {
                return;
            };
            *me.scene.borrow_mut() = Some(name);
            *me.shown.borrow_mut() = None;
            me.history_sig.borrow_mut().clear();
            me.refresh_renders();
        });
        let me = self.clone();
        self.autostart.connect_state_set(move |_, on| {
            let mut c = me.ctx.borrow_mut();
            if c.config.blender.autostart != on {
                c.config.blender.autostart = on;
                if let Err(e) = c.save_config() {
                    drop(c);
                    (me.toast)(&tr!(
                        "Could not save the setting: {e}",
                        e = format!("{:#}", e)
                    ));
                }
            }
            glib::Propagation::Proceed
        });
        let me = self.clone();
        self.start_stop.connect_clicked(move |b| {
            b.set_sensitive(false);
            let (cfg, paths) = me.cfg_paths();
            let running = me.running.get();
            let me2 = me.clone();
            glib::spawn_future_local(async move {
                let r = gio::spawn_blocking(move || {
                    if running {
                        blender::stop(&paths).map(|_| ())
                    } else {
                        blender::start(&cfg, &paths).map(|_| ())
                    }
                })
                .await;
                match r {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => (me2.toast)(&tr!("Blender: {e}", e = format!("{:#}", e))),
                    Err(_) => (me2.toast)(tr!("Blender: internal error")),
                }
                me2.start_stop.set_sensitive(true);
                me2.poll_status();
            });
        });
        // Poll while the page is on screen: status every 3 s, new renders as they land.
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(3, move || {
            let Some(me) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if me.root.is_mapped() {
                me.refresh();
            }
            glib::ControlFlow::Continue
        });
        let me = self.clone();
        self.root.connect_map(move |_| {
            me.check_program();
            me.refresh();
        });
    }

    /// Status and renders (cheap: a socket ping in the background and a folder listing).
    pub fn refresh(self: &Rc<Self>) {
        self.poll_status();
        self.refresh_scenes();
        self.refresh_renders();
    }

    fn poll_status(self: &Rc<Self>) {
        if self.polling.replace(true) {
            return;
        }
        let (cfg, paths) = self.cfg_paths();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || {
                let s = blender::status(&cfg, &paths);
                let alive = if s.running {
                    None
                } else {
                    blender::alive_pid(&paths).map(|p| (p, blender::rss_of(p)))
                };
                (s, alive)
            })
            .await;
            me.polling.set(false);
            let Ok((s, alive)) = r else { return };
            let text = if s.running {
                tr!(
                    "● Running · Blender {v1} · {v2} MB · {v3}",
                    v1 = s.version.as_deref().unwrap_or("?"),
                    v2 = s.rss_mb.unwrap_or(0),
                    v3 = match s.scenes.len() {
                        0 => tr!("no scene").to_string(),
                        1 => tr!("1 scene").to_string(),
                        n => tr!("{n} scenes", n),
                    }
                )
            } else if let Some((_, rss)) = alive {
                tr!("● Working… · {v1} MB", v1 = rss.unwrap_or(0))
            } else {
                let idle = me.ctx.borrow().config.blender.idle_minutes;
                tr!(
                    "○ Stopped · starts when an agent or this page needs it, stops after {idle} min idle",
                    idle
                )
            };
            me.status.set_text(&text);
            let up = s.running || alive.is_some();
            me.running.set(up);
            me.start_stop
                .set_label(if up { tr!("Stop") } else { tr!("Start") });
            if s.running {
                *me.live_scenes.borrow_mut() = s.scenes;
            }
        });
    }

    fn refresh_scenes(self: &Rc<Self>) {
        let (_, paths) = self.cfg_paths();
        let list = blender::rendered_scenes(&paths);
        if *self.listed.borrow() == list {
            return;
        }
        self.filling.set(true);
        while let Some(c) = self.scenes.first_child() {
            self.scenes.remove(&c);
        }
        let current = self.scene.borrow().clone();
        let mut select = None;
        for (name, _) in &list {
            let row = gtk::ListBoxRow::new();
            row.set_widget_name(name);
            let label = gtk::Label::new(Some(&scene_label(name)));
            label.set_xalign(0.0);
            label.set_margin_start(6);
            label.set_margin_top(4);
            label.set_margin_bottom(4);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            row.set_child(Some(&label));
            self.scenes.append(&row);
            if current.as_deref() == Some(name) {
                select = Some(row);
            }
        }
        // Keep the selection; else follow the scene rendered last.
        let select = select.or_else(|| {
            self.scenes
                .row_at_index(0)
                .inspect(|r| *self.scene.borrow_mut() = Some(r.widget_name().to_string()))
        });
        if let Some(r) = select {
            self.scenes.select_row(Some(&r));
        }
        self.filling.set(false);
        *self.listed.borrow_mut() = list;
    }

    fn refresh_renders(self: &Rc<Self>) {
        let Some(scene) = self.scene.borrow().clone() else {
            self.view_stack.set_visible_child(&self.empty);
            self.caption.set_text("");
            self.controls.set_sensitive(false);
            return;
        };
        self.controls.set_sensitive(!self.busy.get());
        let (_, paths) = self.cfg_paths();
        let renders: Vec<PathBuf> = blender::renders_of(&paths, &scene)
            .into_iter()
            .map(|(f, _)| f)
            .collect();
        if *self.history_sig.borrow() == renders {
            return;
        }
        // A new render arrived: show it (the newest), else keep what the user picked.
        let newest_changed = self.history_sig.borrow().first() != renders.first();
        *self.history_sig.borrow_mut() = renders.clone();
        while let Some(c) = self.history.first_child() {
            self.history.remove(&c);
        }
        for f in &renders {
            let b = gtk::Button::new();
            b.add_css_class("flat");
            b.set_tooltip_text(view_of(f).as_deref());
            if let Some(t) = load_texture(f, THUMB, THUMB) {
                let p = gtk::Picture::for_paintable(&t);
                p.set_size_request(THUMB as i32 / 2, THUMB as i32 / 2);
                p.set_content_fit(gtk::ContentFit::Contain);
                b.set_child(Some(&p));
            }
            let me = self.clone();
            let f2 = f.clone();
            b.connect_clicked(move |_| me.show(&f2));
            self.history.append(&b);
        }
        let shown_gone = self
            .shown
            .borrow()
            .as_ref()
            .is_none_or(|s| !renders.contains(s));
        if newest_changed || shown_gone {
            match renders.first() {
                Some(f) => self.show(f),
                None => {
                    self.view_stack.set_visible_child(&self.empty);
                    self.caption.set_text("");
                }
            }
        }
    }

    fn show(&self, f: &Path) {
        match load_texture(f, 0, 0) {
            Some(t) => {
                self.picture.set_paintable(Some(&t));
                self.view_stack.set_visible_child(&self.picture);
                let when = std::fs::metadata(f)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|m| m.elapsed().ok())
                    .map(ago)
                    .unwrap_or_default();
                let scene = self.scene.borrow().clone().unwrap_or_default();
                self.caption.set_text(&format!(
                    "{} · {} · {}",
                    scene_label(&scene),
                    view_of(f).unwrap_or_default(),
                    when
                ));
                *self.shown.borrow_mut() = Some(f.to_path_buf());
            }
            None => self.view_stack.set_visible_child(&self.empty),
        }
    }

    /// The real Blender scene of a renders folder.
    fn scene_name(&self, folder: &str) -> String {
        self.live_scenes
            .borrow()
            .iter()
            .find(|s| blender::safe_name(s) == folder)
            .cloned()
            .unwrap_or_else(|| folder.to_string())
    }

    fn set_busy(&self, on: bool) {
        self.busy.set(on);
        self.spinner.set_spinning(on);
        self.controls
            .set_sensitive(!on && self.scene.borrow().is_some());
    }

    fn render(self: &Rc<Self>, views: Vec<String>, yaw_pitch: Option<(f64, f64)>) {
        let Some(folder) = self.scene.borrow().clone() else {
            return;
        };
        if self.busy.get() {
            return;
        }
        let scene = self.scene_name(&folder);
        let library = (folder == LIBRARY_SCENE)
            .then(|| self.library_file.borrow().clone())
            .flatten();
        let engine = ENGINES[self.engine.selected() as usize].to_string();
        let (cfg, paths) = self.cfg_paths();
        self.set_busy(true);
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || {
                // After a restart the library scene is empty: bring the model back first.
                if let Some(f) = &library {
                    let live = blender::ping(&paths)
                        .and_then(|v| v["scenes"].as_array().cloned())
                        .unwrap_or_default();
                    if !live.iter().any(|s| s.as_str() == Some(LIBRARY_SCENE)) {
                        blender::import(&cfg, &paths, LIBRARY_SCENE, f, true)?;
                    }
                }
                let r =
                    blender::render(&cfg, &paths, &scene, &views, None, Some(&engine), yaw_pitch)?;
                blender::prune_renders(&paths, cfg.blender.keep_renders);
                Ok::<_, anyhow::Error>(r)
            })
            .await;
            me.set_busy(false);
            match r {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => (me.toast)(&tr!("Render failed: {v1}", v1 = first_line(&e))),
                Err(_) => (me.toast)(tr!("Render failed")),
            }
            me.refresh();
        });
    }

    /// Opens a library model: imported alone into the `library` scene and rendered (iso and front).
    pub fn view_file(self: &Rc<Self>, file: PathBuf) {
        if self.busy.get() {
            (self.toast)(tr!("Blender is busy: try again in a moment"));
            return;
        }
        *self.library_file.borrow_mut() = Some(file.clone());
        *self.scene.borrow_mut() = Some(LIBRARY_SCENE.to_string());
        self.history_sig.borrow_mut().clear();
        self.yaw.set(-45.0);
        let (cfg, paths) = self.cfg_paths();
        self.set_busy(true);
        self.status.set_text(tr!("● Loading the model in Blender…"));
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || {
                let r = blender::view_file(&cfg, &paths, &file, &["iso".into(), "front".into()])?;
                blender::prune_renders(&paths, cfg.blender.keep_renders);
                Ok::<_, anyhow::Error>(r)
            })
            .await;
            me.set_busy(false);
            match r {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    (me.toast)(&tr!("Could not show the model: {v1}", v1 = first_line(&e)))
                }
                Err(_) => (me.toast)(tr!("Could not show the model")),
            }
            me.listed.borrow_mut().clear();
            me.refresh();
        });
    }
}

/// Starts RoVibe's Blender in the background when `[blender] autostart` is on and Blender is installed.
pub fn autostart(ctx: &Shared) {
    let (cfg, paths) = {
        let c = ctx.borrow();
        (c.config.clone(), c.paths.clone())
    };
    if !cfg.blender.autostart
        || rovibe_core::util::find_program(&cfg.assets.blender).is_none()
        || std::env::var_os("ROVIBE_NO_BLENDER").is_some()
    {
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = blender::start(&cfg, &paths) {
            eprintln!("rovibe: Blender did not start: {e:#}");
        }
    });
}

fn first_line(e: &anyhow::Error) -> String {
    let s = format!("{e:#}");
    let s = s.lines().last().unwrap_or("").trim().to_string();
    s.chars().take(200).collect()
}

/// `1733490000000-iso.png` → `iso`.
fn view_of(f: &Path) -> Option<String> {
    let stem = f.file_stem()?.to_str()?;
    stem.split_once('-').map(|(_, v)| v.to_string())
}

fn scene_label(folder: &str) -> String {
    if folder == LIBRARY_SCENE {
        tr!("Asset library").into()
    } else if let Some(agent) = folder.strip_suffix("-asset") {
        tr!("{agent} · assets", agent)
    } else {
        folder.to_string()
    }
}

fn ago(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..=59 => tr!("just now").into(),
        60..=3599 => tr!("{v1} min ago", v1 = s / 60),
        3600..=86399 => tr!("{v1} h ago", v1 = s / 3600),
        _ => tr!("{v1} days ago", v1 = s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            view_of(Path::new("/x/1733490000000-iso_back.png")).as_deref(),
            Some("iso_back")
        );
        assert_eq!(
            view_of(Path::new("/x/1-yaw-45.png")).as_deref(),
            Some("yaw-45")
        );
        assert_eq!(scene_label("library"), "Asset library");
        assert_eq!(scene_label("boat-1-asset"), "boat-1 · assets");
        assert_eq!(ago(Duration::from_secs(130)), "2 min ago");
    }
}
