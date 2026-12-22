//! "Assets" page, the reserve (plan §6.3): search by words at once, then by meaning in the background,
//! with kind and "to read again" filters, a gallery (`GridView`, recycled cells) whose thumbnails are
//! decoded on demand into an LRU cache bounded in bytes, and a detail pane with the big preview, sound
//! playback, metadata, Roblox ids, the card (description, style, mood, verdict) and "forget". Imports
//! and the scan of the games' folders run the `rovibe` command in the background.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rovibe_core::assets::{self, Asset, AssetEdit, Query};
use rovibe_core::config::ASSET_KINDS;
use rovibe_core::util::{expand_tilde, now};

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

/// Decodes one of RoVibe's preview PNGs into a texture, at most `max_w`×`max_h` (0: full size).
pub(crate) fn load_texture(path: &Path, max_w: u32, max_h: u32) -> Option<gdk::Texture> {
    let mut img = image::open(path).ok()?;
    if max_w > 0 && (img.width() > max_w || img.height() > max_h) {
        img = img.thumbnail(max_w, max_h);
    }
    let img = img.to_rgba8();
    let (w, h) = img.dimensions();
    let bytes = glib::Bytes::from_owned(img.into_raw());
    Some(
        gdk::MemoryTexture::new(
            w as i32,
            h as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            w as usize * 4,
        )
        .upcast(),
    )
}

/// Size of a gallery picture: thumbnails are kept at this size, not at the preview's.
const CELL_W: u32 = 140;
const CELL_H: u32 = 90;

/// Thumbnail textures, most recently used last, bounded in decoded bytes.
struct Thumbs {
    map: HashMap<String, (gdk::Texture, usize)>,
    order: VecDeque<String>,
    bytes: usize,
    budget: usize,
}

impl Thumbs {
    fn get(&mut self, path: &str) -> Option<gdk::Texture> {
        if let Some((t, _)) = self.map.get(path) {
            let t = t.clone();
            self.order.retain(|p| p != path);
            self.order.push_back(path.to_string());
            return Some(t);
        }
        let t = load_texture(&expand_tilde(path), CELL_W, CELL_H)?;
        let size = (t.width() * t.height() * 4) as usize;
        self.map.insert(path.to_string(), (t.clone(), size));
        self.order.push_back(path.to_string());
        self.bytes += size;
        while self.bytes > self.budget && self.order.len() > 1 {
            if let Some(old) = self.order.pop_front() {
                if let Some((_, s)) = self.map.remove(&old) {
                    self.bytes -= s;
                }
            }
        }
        Some(t)
    }

    fn forget(&mut self, path: &str) {
        if let Some((_, s)) = self.map.remove(path) {
            self.bytes -= s;
            self.order.retain(|p| p != path);
        }
    }
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "sfx" | "music" | "voice" => "audio-x-generic-symbolic",
        "texture" | "image" | "vfx" => "image-x-generic-symbolic",
        "animation" => "media-playlist-repeat-symbolic",
        _ => "applications-engineering-symbolic",
    }
}

fn is_audio(kind: &str) -> bool {
    matches!(kind, "sfx" | "music" | "voice")
}

fn duration(ms: Option<i64>) -> String {
    match ms {
        Some(ms) if ms >= 60_000 => format!("{}:{:02}", ms / 60_000, (ms / 1000) % 60),
        Some(ms) => format!("{:.1} s", ms as f64 / 1000.0),
        None => String::new(),
    }
}

fn subtitle(a: &Asset) -> String {
    let mut parts = vec![a.kind.clone()];
    let d = duration(a.duration_ms);
    if !d.is_empty() {
        parts.push(d);
    }
    if let (Some(w), Some(h)) = (a.width, a.height) {
        parts.push(format!("{w}×{h}"));
    }
    if let Some(p) = a.polycount {
        parts.push(tr!("{p} polygons", p));
    }
    if !a.uploads.is_empty() {
        parts.push(tr!("on Roblox").into());
    }
    if a.described_by.as_deref() == Some("auto") {
        parts.push(tr!("guessed").into());
    }
    if a.verdict.as_deref() == Some("rejected") {
        parts.push(tr!("rejected").into());
    }
    if a.uses > 0 {
        parts.push(tr!("reused {n}×", n = a.uses));
    }
    parts.join(" · ")
}

/// GTK's media backend aborts the process when GStreamer's `playbin` is missing, so look for the
/// plugin that provides it before creating a `MediaFile`.
fn gst_playbin_available() -> bool {
    thread_local!(static FOUND: bool = {
        let mut dirs: Vec<PathBuf> = ["GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_PATH_1_0", "GST_PLUGIN_PATH"]
            .iter()
            .filter_map(std::env::var_os)
            .flat_map(|v| std::env::split_paths(&v).collect::<Vec<_>>())
            .collect();
        dirs.extend(
            ["/usr/lib/gstreamer-1.0", "/usr/lib64/gstreamer-1.0", "/usr/lib/x86_64-linux-gnu/gstreamer-1.0"]
                .map(PathBuf::from),
        );
        dirs.iter().any(|d| d.join("libgstplayback.so").exists())
    });
    FOUND.with(|f| *f)
}

/// A command-line player for when GStreamer's playback plugin is missing.
fn external_player_cmd() -> Option<&'static str> {
    ["pw-play", "paplay", "aplay", "ffplay"]
        .into_iter()
        .find(|p| rovibe_core::util::find_program(p).is_some())
}

/// Plays an audio file with that player; `force_exit` stops it.
pub fn play_file(file: &std::path::Path) -> Result<gio::Subprocess, String> {
    let cmd = external_player_cmd().ok_or_else(|| {
        tr!("No audio player found (install gst-plugins-base or pipewire).").to_string()
    })?;
    let mut argv: Vec<&std::ffi::OsStr> = vec![std::ffi::OsStr::new(cmd)];
    if cmd == "ffplay" {
        argv.extend(["-nodisp", "-autoexit", "-loglevel", "quiet"].map(std::ffi::OsStr::new));
    }
    argv.push(file.as_os_str());
    gio::Subprocess::newv(
        &argv,
        gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE,
    )
    .map_err(|e| e.to_string())
}

/// Opens a model file on the Blender page.
pub type OpenModel = Rc<dyn Fn(PathBuf)>;

pub struct AssetsPage {
    pub root: gtk::Widget,
    ctx: Shared,
    window: RefCell<Option<gtk::Window>>,
    toast: Rc<dyn Fn(&str)>,
    search: gtk::SearchEntry,
    kind: gtk::DropDown,
    review: gtk::ToggleButton,
    count: gtk::Label,
    /// The search the meaning results being computed belong to (newer searches win).
    asked: std::cell::Cell<u64>,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    detail: gtk::Box,
    thumbs: Rc<RefCell<Thumbs>>,
    /// The library changed while the page was hidden: reload when it is shown.
    stale: std::cell::Cell<bool>,
    /// Keeps the sound of the detail pane alive (and stops it when another asset is shown).
    media: RefCell<Option<gtk::MediaFile>>,
    /// Opens a model on the Blender page (set by the window).
    view_3d: RefCell<Option<OpenModel>>,
}

impl AssetsPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<AssetsPage> {
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(tr!("Search sounds, music, voices, textures, models…")));
        search.set_hexpand(true);
        let mut kinds = vec![tr!("All kinds")];
        kinds.extend(ASSET_KINDS.iter().map(|(k, _)| *k));
        let kind = gtk::DropDown::from_strings(&kinds);
        let count = gtk::Label::new(None);
        count.add_css_class("dim-label");
        let import_files = gtk::Button::with_label(tr!("Import files…"));
        import_files.set_tooltip_text(Some(tr!("Copy files into the library")));
        let import_folder = gtk::Button::with_label(tr!("Index a folder…"));
        import_folder.set_tooltip_text(Some(tr!(
            "Index every asset of a folder where it is (nothing is copied), with its asset_ids.json"
        )));
        let review = gtk::ToggleButton::with_label(tr!("To read again"));
        review.set_tooltip_text(Some(tr!(
            "Descriptions guessed by the inventory, and assets marked for another look"
        )));
        let scan = gtk::Button::with_label(tr!("Inventory"));
        scan.set_tooltip_text(Some(tr!(
            "Search the games' folders for assets the library does not have yet, then describe the new ones \
             (this also runs by itself after agents' sessions)"
        )));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        bar.set_margin_top(8);
        bar.set_margin_bottom(8);
        bar.set_margin_start(12);
        bar.set_margin_end(12);
        for w in [
            search.upcast_ref::<gtk::Widget>(),
            kind.upcast_ref(),
            review.upcast_ref(),
            count.upcast_ref(),
            scan.upcast_ref(),
            import_files.upcast_ref(),
            import_folder.upcast_ref(),
        ] {
            bar.append(w);
        }

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        let thumbs = Rc::new(RefCell::new(Thumbs {
            map: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            budget: 16 * 1024 * 1024,
        }));

        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let cell = gtk::Box::new(gtk::Orientation::Vertical, 4);
            cell.set_margin_top(6);
            cell.set_margin_bottom(6);
            cell.set_margin_start(6);
            cell.set_margin_end(6);
            let pic = gtk::Picture::new();
            pic.set_size_request(CELL_W as i32, CELL_H as i32);
            pic.set_content_fit(gtk::ContentFit::Contain);
            pic.set_can_shrink(true);
            let name = gtk::Label::new(None);
            name.set_ellipsize(gtk::pango::EllipsizeMode::End);
            name.set_max_width_chars(18);
            let sub = gtk::Label::new(None);
            sub.add_css_class("caption");
            sub.add_css_class("dim-label");
            sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
            sub.set_max_width_chars(18);
            cell.append(&pic);
            cell.append(&name);
            cell.append(&sub);
            item.set_child(Some(&cell));
        });
        let th = thumbs.clone();
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(obj) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            let a = obj.borrow::<Asset>();
            let cell = item.child().and_downcast::<gtk::Box>().unwrap();
            let pic = cell.first_child().and_downcast::<gtk::Picture>().unwrap();
            let name = pic.next_sibling().and_downcast::<gtk::Label>().unwrap();
            let sub = name.next_sibling().and_downcast::<gtk::Label>().unwrap();
            name.set_text(&a.name);
            sub.set_text(&subtitle(&a));
            cell.set_tooltip_text(Some(&a.file_path));
            let tex = a.preview_paths.first().and_then(|p| th.borrow_mut().get(p));
            match tex {
                Some(t) => pic.set_paintable(Some(&t)),
                None => {
                    let theme = gtk::IconTheme::for_display(&pic.display());
                    let icon = theme.lookup_icon(
                        kind_icon(&a.kind),
                        &[],
                        48,
                        1,
                        gtk::TextDirection::None,
                        gtk::IconLookupFlags::empty(),
                    );
                    pic.set_paintable(Some(&icon));
                }
            }
        });
        factory.connect_unbind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            if let Some(cell) = item.child().and_downcast::<gtk::Box>() {
                if let Some(pic) = cell.first_child().and_downcast::<gtk::Picture>() {
                    pic.set_paintable(gdk::Paintable::NONE);
                }
            }
        });
        let grid = gtk::GridView::new(Some(selection.clone()), Some(factory));
        grid.set_max_columns(12);
        grid.set_min_columns(2);
        let grid_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&grid)
            .vexpand(true)
            .hexpand(true)
            .build();

        let detail = gtk::Box::new(gtk::Orientation::Vertical, 8);
        detail.set_margin_top(12);
        detail.set_margin_bottom(12);
        detail.set_margin_start(12);
        detail.set_margin_end(12);
        let detail_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&detail)
            .width_request(340)
            .build();

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.set_start_child(Some(&grid_scroll));
        paned.set_end_child(Some(&detail_scroll));
        paned.set_resize_end_child(false);
        paned.set_shrink_end_child(false);
        paned.set_vexpand(true);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&paned);

        let page = Rc::new(AssetsPage {
            root: root.upcast(),
            ctx,
            window: RefCell::new(None),
            toast,
            search,
            kind,
            review,
            count,
            asked: std::cell::Cell::new(0),
            store,
            selection,
            detail,
            thumbs,
            stale: std::cell::Cell::new(true),
            media: RefCell::new(None),
            view_3d: RefCell::new(None),
        });
        let p = page.clone();
        page.root.connect_map(move |_| {
            if p.stale.get() {
                p.reload();
            }
        });

        let p = page.clone();
        page.search.connect_search_changed(move |_| p.reload());
        let p = page.clone();
        page.kind.connect_selected_notify(move |_| p.reload());
        let p = page.clone();
        page.review.connect_toggled(move |_| p.reload());
        let p = page.clone();
        scan.connect_clicked(move |_| p.inventory());
        let p = page.clone();
        page.selection
            .connect_selection_changed(move |_, _, _| p.show_selected());
        let p = page.clone();
        import_files.connect_clicked(move |_| p.pick_files());
        let p = page.clone();
        import_folder.connect_clicked(move |_| p.pick_folder());
        page.show_empty_detail();
        page
    }

    pub fn set_window(&self, w: &impl IsA<gtk::Window>) {
        *self.window.borrow_mut() = Some(w.clone().upcast());
    }

    fn kind_filter(&self) -> Option<String> {
        let i = self.kind.selected() as usize;
        (i > 0).then(|| ASSET_KINDS[i - 1].0.to_string())
    }

    fn query(&self) -> Query {
        Query {
            text: self.search.text().to_string(),
            kind: self.kind_filter(),
            limit: 500,
            to_review: self.review.is_active(),
            include_rejected: self.review.is_active(),
            ..Default::default()
        }
    }

    /// Runs the search again (on typing, filter change, database change): words at once, then the
    /// meaning (the embedding server may take seconds the first time) without holding the window.
    pub fn reload(self: &Rc<Self>) {
        // Nothing is loaded while the page is hidden (no thumbnails decoded, no rows built).
        if !self.root.is_mapped() {
            self.stale.set(true);
            return;
        }
        self.stale.set(false);
        let q = self.query();
        let n = self.asked.get() + 1;
        self.asked.set(n);
        let hits = assets::search(&self.ctx.borrow().db, &q);
        self.show_hits(hits);
        let (semantic, db_file, cfg) = {
            let c = self.ctx.borrow();
            (
                c.config.memory.semantic,
                c.paths.db_file(),
                c.config.clone(),
            )
        };
        if !semantic || assets::query_terms(&q.text).is_empty() {
            return;
        }
        let me = self.clone();
        let text = q.text.clone();
        glib::spawn_future_local(async move {
            let near = gio::spawn_blocking(move || {
                rovibe_core::db::open(&db_file)
                    .map(|conn| rovibe_core::semantic::nearest_assets(&conn, &cfg, &text, 60))
                    .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            if near.is_empty() || me.asked.get() != n {
                return;
            }
            let hits = assets::search_with(&me.ctx.borrow().db, &me.query(), &near);
            me.show_hits(hits);
        });
    }

    fn show_hits(self: &Rc<Self>, hits: anyhow::Result<Vec<assets::Hit>>) {
        let selected = self.selected().map(|a| a.id);
        let hits = match hits {
            Ok(h) => h,
            Err(e) => {
                self.count.set_text(&format!("{e:#}"));
                return;
            }
        };
        let total = assets::count(&self.ctx.borrow().db).unwrap_or(0);
        self.count.set_text(&format!("{} / {total}", hits.len()));
        let objs: Vec<glib::BoxedAnyObject> = hits
            .into_iter()
            .map(|h| glib::BoxedAnyObject::new(h.asset))
            .collect();
        self.store.splice(0, self.store.n_items(), &objs);
        let pos = selected.and_then(|id| {
            (0..self.store.n_items()).find(|i| {
                self.store
                    .item(*i)
                    .and_downcast::<glib::BoxedAnyObject>()
                    .is_some_and(|o| o.borrow::<Asset>().id == id)
            })
        });
        match pos {
            Some(p) => self.selection.set_selected(p),
            None => {
                self.selection.set_selected(gtk::INVALID_LIST_POSITION);
                self.show_empty_detail();
            }
        }
    }

    /// Scan of the games' folders and descriptions of what nobody described, in the background.
    fn inventory(self: &Rc<Self>) {
        (self.toast)(tr!(
            "Inventory started: new files first, then descriptions…"
        ));
        let me = self.clone();
        run_rovibe(vec!["assets".into(), "inventory".into()], move |r| {
            match r {
                Ok(v) => {
                    let added = v["scan"]["added"].as_array().map_or(0, |a| a.len());
                    let described = v["describe"]["described"].as_array().map_or(0, |a| a.len());
                    let failed = v["describe"]["failed"]
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(|f| f.as_str())
                        .map(|f| format!(" ({f})"))
                        .unwrap_or_default();
                    (me.toast)(&format!(
                        "{}{failed}",
                        tr!(
                            "{added} new assets found, {described} described",
                            added,
                            described
                        )
                    ));
                }
                Err(e) => (me.toast)(&e),
            }
            me.reload();
        });
    }

    fn selected(&self) -> Option<Asset> {
        self.selection
            .selected_item()
            .and_downcast::<glib::BoxedAnyObject>()
            .map(|o| o.borrow::<Asset>().clone())
    }

    fn clear_detail(&self) {
        if let Some(m) = self.media.borrow_mut().take() {
            m.set_playing(false);
        }
        while let Some(c) = self.detail.first_child() {
            self.detail.remove(&c);
        }
    }

    fn show_empty_detail(&self) {
        self.clear_detail();
        let s = adw::StatusPage::new();
        s.set_icon_name(Some("folder-pictures-symbolic"));
        s.set_title(tr!("Asset library"));
        s.set_description(Some(tr!(
            "Select an asset to preview it. Agents search this library before generating anything, \
             and what they generate lands here."
        )));
        s.set_vexpand(true);
        self.detail.append(&s);
    }

    pub fn set_view_3d(&self, f: OpenModel) {
        *self.view_3d.borrow_mut() = Some(f);
    }

    fn show_selected(self: &Rc<Self>) {
        let Some(a) = self.selected() else {
            self.show_empty_detail();
            return;
        };
        self.clear_detail();
        let d = &self.detail;
        if let Some(p) = a.preview_paths.first() {
            if let Some(t) = load_texture(&expand_tilde(p), 0, 0) {
                let pic = gtk::Picture::for_paintable(&t);
                pic.set_content_fit(gtk::ContentFit::Contain);
                pic.set_size_request(-1, if is_audio(&a.kind) { 90 } else { 220 });
                d.append(&pic);
            }
        }
        let title = gtk::Label::new(Some(&a.name));
        title.add_css_class("title-2");
        title.set_wrap(true);
        title.set_xalign(0.0);
        d.append(&title);
        let sub = gtk::Label::new(Some(&subtitle(&a)));
        sub.add_css_class("dim-label");
        sub.set_xalign(0.0);
        d.append(&sub);

        let file = expand_tilde(&a.file_path);
        if rovibe_core::blender::is_model(&file) && file.is_file() {
            if let Some(open) = self.view_3d.borrow().clone() {
                let b = gtk::Button::with_label(tr!("View in 3D"));
                b.set_tooltip_text(Some(tr!(
                    "Open it in RoVibe's Blender: turn around it, render other views"
                )));
                b.set_halign(gtk::Align::Start);
                b.connect_clicked(move |_| open(file.clone()));
                d.append(&b);
            }
        }

        if is_audio(&a.kind) && Path::new(&a.file_path).exists() {
            if gst_playbin_available() {
                // GStreamer costs tens of MB: it is loaded on the first press of Play, not on selection.
                let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
                play.set_tooltip_text(Some(tr!("Play")));
                slot.append(&play);
                d.append(&slot);
                let me = self.clone();
                let file = a.file_path.clone();
                play.connect_clicked(move |b| {
                    let media = gtk::MediaFile::for_filename(&file);
                    let controls = gtk::MediaControls::new(Some(&media));
                    controls.set_hexpand(true);
                    slot.remove(b);
                    slot.append(&controls);
                    media.play();
                    *me.media.borrow_mut() = Some(media);
                });
            } else {
                d.append(&self.external_player(&a.file_path));
            }
        }

        let info = gtk::ListBox::new();
        info.add_css_class("boxed-list");
        info.set_selection_mode(gtk::SelectionMode::None);
        let row = |title: &str, value: &str| {
            let r = adw::ActionRow::new();
            r.set_title(title);
            r.set_subtitle(&glib::markup_escape_text(value));
            r.set_subtitle_selectable(true);
            r.add_css_class("property");
            r
        };
        let file = row(
            if a.stored {
                tr!("File (in the library)")
            } else {
                tr!("File (indexed where it is)")
            },
            &a.file_path,
        );
        let open = gtk::Button::from_icon_name("folder-open-symbolic");
        open.set_tooltip_text(Some(tr!("Show in the file manager")));
        open.set_valign(gtk::Align::Center);
        open.add_css_class("flat");
        let path = PathBuf::from(&a.file_path);
        let me = self.clone();
        open.connect_clicked(move |_| {
            let l = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
            let w = me.window.borrow().clone();
            let me2 = me.clone();
            l.open_containing_folder(w.as_ref(), gio::Cancellable::NONE, move |r| {
                if let Err(e) = r {
                    (me2.toast)(&e.to_string());
                }
            });
        });
        file.add_suffix(&open);
        info.append(&file);
        let written_by = a.described_by.as_deref().map(|b| match b {
            "auto" => tr!("guessed by the inventory: read it again").to_string(),
            "agent" => tr!("an agent").to_string(),
            _ => tr!("you").to_string(),
        });
        let verdict = a.verdict.as_deref().map(|v| match v {
            "kept" => tr!("kept").to_string(),
            "review" => tr!("to look at again").to_string(),
            _ => tr!("rejected: never offered again").to_string(),
        });
        let variant = a.variant_of.map(|v| format!("#{v}"));
        for (t, v) in [
            (tr!("Description"), &a.description),
            (tr!("Written by"), &written_by),
            (tr!("Keywords"), &a.keywords),
            (tr!("Style"), &a.style),
            (tr!("Mood"), &a.mood),
            (tr!("Verdict"), &verdict),
            (tr!("New version of"), &variant),
            (tr!("License"), &a.license),
            (tr!("Generated by"), &a.origin_tool),
            (tr!("Prompt"), &a.origin_prompt),
            (tr!("Seed"), &a.origin_seed),
        ] {
            if let Some(v) = v.as_deref().filter(|v| !v.is_empty()) {
                info.append(&row(t, v));
            }
        }
        if let Some(j) = a
            .recipe
            .as_ref()
            .and_then(|r| r.get("justification"))
            .and_then(|j| j.as_str())
        {
            info.append(&row(tr!("Why it was generated"), j));
        }
        if !a.games.is_empty() {
            info.append(&row(tr!("Games"), &a.games.join(", ")));
        }
        for u in &a.uploads {
            let r = row(
                tr!("Roblox asset"),
                &format!(
                    "rbxassetid://{}{}",
                    u.roblox_asset_id,
                    u.game
                        .as_deref()
                        .map(|g| format!(" · {g}"))
                        .unwrap_or_default()
                ),
            );
            let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
            copy.set_tooltip_text(Some(tr!("Copy the id")));
            copy.set_valign(gtk::Align::Center);
            copy.add_css_class("flat");
            let id = u.roblox_asset_id.to_string();
            let me = self.clone();
            copy.connect_clicked(move |b| {
                b.clipboard().set_text(&id);
                (me.toast)(tr!("Roblox id copied"));
            });
            r.add_suffix(&copy);
            info.append(&r);
        }
        d.append(&info);

        // Editing.
        let edit = gtk::ListBox::new();
        edit.add_css_class("boxed-list");
        edit.set_selection_mode(gtk::SelectionMode::None);
        edit.set_margin_top(12);
        let entry = |title: &str, v: &str| {
            let e = adw::EntryRow::new();
            e.set_title(title);
            e.set_text(v);
            crate::dictate::row(&e);
            edit.append(&e);
            e
        };
        let name = entry(tr!("Name"), &a.name);
        let desc = entry(tr!("Description"), a.description.as_deref().unwrap_or(""));
        let keys = entry(tr!("Keywords"), a.keywords.as_deref().unwrap_or(""));
        let style = entry(tr!("Style"), a.style.as_deref().unwrap_or(""));
        let mood = entry(tr!("Mood"), a.mood.as_deref().unwrap_or(""));
        let verdicts = [
            tr!("Not judged"),
            tr!("Kept"),
            tr!("To look at again"),
            tr!("Rejected"),
        ];
        let verdict_row = adw::ComboRow::new();
        verdict_row.set_title(tr!("Verdict"));
        verdict_row.set_model(Some(&gtk::StringList::new(&verdicts)));
        verdict_row.set_selected(match a.verdict.as_deref() {
            Some("kept") => 1,
            Some("review") => 2,
            Some("rejected") => 3,
            _ => 0,
        });
        edit.append(&verdict_row);
        d.append(&edit);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        buttons.set_margin_top(6);
        let save = gtk::Button::with_label(tr!("Save changes"));
        save.add_css_class("suggested-action");
        if a.described_by.as_deref() == Some("auto") {
            save.set_label(tr!("Right, save"));
            save.set_tooltip_text(Some(tr!(
                "The guessed description becomes yours (corrected or not)"
            )));
        }
        let forget = gtk::Button::with_label(tr!("Forget…"));
        forget.add_css_class("destructive-action");
        forget.set_tooltip_text(Some(tr!(
            "Remove it from the library; the file itself is kept"
        )));
        buttons.append(&save);
        buttons.append(&forget);
        d.append(&buttons);

        let me = self.clone();
        let id = a.id;
        save.connect_clicked(move |_| {
            let opt = |e: &adw::EntryRow| {
                let t = e.text().trim().to_string();
                Some(if t.is_empty() { None } else { Some(t) })
            };
            let r = {
                let ctx = me.ctx.borrow();
                assets::edit(
                    &ctx.db,
                    id,
                    &AssetEdit {
                        name: Some(name.text().trim().to_string()),
                        description: opt(&desc),
                        keywords: opt(&keys),
                        style: opt(&style),
                        mood: opt(&mood),
                        verdict: Some(match verdict_row.selected() {
                            1 => Some("kept".into()),
                            2 => Some("review".into()),
                            3 => Some("rejected".into()),
                            _ => None,
                        }),
                        // Saving from here means the user read it: a guessed description is theirs now.
                        described_by: Some("user".into()),
                        ..Default::default()
                    },
                    now(),
                )
            };
            match r {
                Ok(_) => {
                    (me.toast)(tr!("Saved"));
                    me.reload();
                }
                Err(e) => (me.toast)(&format!("{e:#}")),
            }
        });
        let me = self.clone();
        forget.connect_clicked(move |_| me.confirm_forget(id));
    }

    fn external_player(self: &Rc<Self>, file: &str) -> gtk::Widget {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        if external_player_cmd().is_none() {
            let l = gtk::Label::new(Some(tr!(
                "No audio player found (install gst-plugins-base or pipewire)."
            )));
            l.add_css_class("dim-label");
            l.set_wrap(true);
            row.append(&l);
            return row.upcast();
        }
        let play = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play.set_tooltip_text(Some(tr!("Play")));
        let stop = gtk::Button::from_icon_name("media-playback-stop-symbolic");
        stop.set_tooltip_text(Some(tr!("Stop")));
        row.append(&play);
        row.append(&stop);
        let running: Rc<RefCell<Option<gio::Subprocess>>> = Rc::default();
        let file = file.to_string();
        let r = running.clone();
        let me = self.clone();
        play.connect_clicked(move |_| {
            if let Some(p) = r.borrow_mut().take() {
                p.force_exit();
            }
            match play_file(std::path::Path::new(&file)) {
                Ok(p) => *r.borrow_mut() = Some(p),
                Err(e) => (me.toast)(&e),
            }
        });
        let r = running.clone();
        stop.connect_clicked(move |_| {
            if let Some(p) = r.borrow_mut().take() {
                p.force_exit();
            }
        });
        // Stop the sound when the pane shows another asset.
        row.connect_unrealize(move |_| {
            if let Some(p) = running.borrow_mut().take() {
                p.force_exit();
            }
        });
        row.upcast()
    }

    fn confirm_forget(self: &Rc<Self>, id: i64) {
        let dlg = adw::AlertDialog::new(
            Some(tr!("Forget this asset?")),
            Some(tr!(
                "It leaves the library and its previews are deleted. The file itself stays on disk."
            )),
        );
        dlg.add_responses(&[("cancel", tr!("Cancel")), ("forget", tr!("Forget"))]);
        dlg.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
        dlg.set_default_response(Some("cancel"));
        let me = self.clone();
        dlg.connect_response(None, move |_, r| {
            if r != "forget" {
                return;
            }
            let res = {
                let ctx = me.ctx.borrow();
                let r = assets::remove(&ctx.db, &ctx.config, id, false);
                if r.is_ok() {
                    let _ = rovibe_core::journal::log(
                        &ctx.db,
                        "user",
                        None,
                        "assets.rm",
                        &serde_json::json!({ "id": id }),
                    );
                }
                r
            };
            match res {
                Ok(a) => {
                    for p in &a.preview_paths {
                        me.thumbs.borrow_mut().forget(p);
                    }
                    (me.toast)(&tr!("Forgot {name}", name = a.name));
                    me.reload();
                }
                Err(e) => (me.toast)(&format!("{e:#}")),
            }
        });
        let w = self.window.borrow().clone();
        dlg.present(w.as_ref());
    }

    fn import(self: &Rc<Self>, paths: Vec<PathBuf>, what: &str) {
        if paths.is_empty() {
            return;
        }
        (self.toast)(&tr!("Importing {what}…", what));
        let mut args = vec!["assets".to_string(), "import".to_string()];
        args.extend(paths.iter().map(|p| p.to_string_lossy().into_owned()));
        let me = self.clone();
        run_rovibe(args, move |r| {
            match r {
                Ok(v) => {
                    let (mut added, mut known, mut failed) = (0, 0, 0);
                    for x in v.as_array().into_iter().flatten() {
                        if let Some(f) = x.get("folder") {
                            added += f["added"].as_array().map_or(0, |a| a.len());
                            known += f["duplicates"].as_u64().unwrap_or(0) as usize;
                            failed += f["failed"].as_array().map_or(0, |a| a.len());
                        } else if x["file"]["outcome"] == "added" {
                            added += 1;
                        } else {
                            known += 1;
                        }
                    }
                    (me.toast)(&tr!(
                        "{added} added, {known} already known, {failed} failed",
                        added,
                        known,
                        failed
                    ));
                }
                Err(e) => (me.toast)(&e),
            }
            me.reload();
        });
    }

    fn pick_files(self: &Rc<Self>) {
        let d = gtk::FileDialog::new();
        d.set_title(tr!("Import into the asset library"));
        let me = self.clone();
        let w = self.window.borrow().clone();
        d.open_multiple(w.as_ref(), gio::Cancellable::NONE, move |r| {
            let Ok(list) = r else { return };
            let paths: Vec<PathBuf> = (0..list.n_items())
                .filter_map(|i| list.item(i).and_downcast::<gio::File>())
                .filter_map(|f| f.path())
                .collect();
            let n = paths.len();
            me.import(paths, &tr!("{n} files", n));
        });
    }

    fn pick_folder(self: &Rc<Self>) {
        let d = gtk::FileDialog::new();
        d.set_title(tr!("Index a folder of assets"));
        let me = self.clone();
        let w = self.window.borrow().clone();
        d.select_folder(w.as_ref(), gio::Cancellable::NONE, move |r| {
            if let Some(p) = r.ok().and_then(|f| f.path()) {
                me.import(vec![p], tr!("the folder"));
            }
        });
    }
}
