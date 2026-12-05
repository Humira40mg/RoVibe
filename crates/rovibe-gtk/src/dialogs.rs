//! In-window dialogs (adw::Dialog draws inside the main window: nothing floats under a tiling WM).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use rovibe_core::config::Environment;
use rovibe_core::{Ctx, games};

pub type Shared = Rc<RefCell<Ctx>>;

/// A row with a "Choose…" button that opens the folder picker and shows the chosen path.
fn folder_row(
    title: &str,
    subtitle: &str,
    parent: &gtk::Widget,
) -> (adw::ActionRow, Rc<RefCell<Option<PathBuf>>>) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let chosen: Rc<RefCell<Option<PathBuf>>> = Rc::default();
    let button = gtk::Button::with_label("Choose…");
    button.set_valign(gtk::Align::Center);
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    let (r, c, p) = (row.clone(), chosen.clone(), parent.clone());
    button.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::builder()
            .title("Choose a folder")
            .modal(true)
            .build();
        let (r, c) = (r.clone(), c.clone());
        let win = p.root().and_downcast::<gtk::Window>();
        dialog.select_folder(win.as_ref(), gio::Cancellable::NONE, move |res| {
            if let Some(path) = res.ok().and_then(|f| f.path()) {
                r.set_subtitle(&rovibe_core::util::display_path(&path));
                *c.borrow_mut() = Some(path);
            }
        });
    });
    (row, chosen)
}

fn error_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("error");
    l.set_wrap(true);
    l.set_visible(false);
    l
}

fn frame(title: &str, body: &gtk::Widget, action_label: &str) -> (adw::Dialog, gtk::Button) {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(520)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label(action_label);
    ok.add_css_class("suggested-action");
    header.pack_end(&ok);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let clamp = adw::Clamp::builder()
        .child(body)
        .margin_top(12)
        .margin_bottom(18)
        .margin_start(12)
        .margin_end(12)
        .build();
    view.set_content(Some(&clamp));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&ok));
    (dialog, ok)
}

pub fn add_environment(parent: &gtk::Widget, ctx: Shared, done: impl Fn() + 'static) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .description("An environment is where RoVibe saves your work: code, assets, worlds, backups and captures, \
                      in subfolders of one root folder. You can change each subfolder later.")
        .build();
    let name = adw::EntryRow::builder().title("Name").build();
    let (root, chosen) = folder_row("Root folder", "Not chosen", parent);
    group.add(&name);
    group.add(&root);
    let err = error_label();
    body.append(&group);
    body.append(&err);
    let (dialog, ok) = frame("New environment", body.upcast_ref(), "Create");
    let d = dialog.clone();
    let done = Rc::new(done);
    ok.connect_clicked(move |_| {
        let n = name.text().trim().to_string();
        let result = (|| -> anyhow::Result<()> {
            anyhow::ensure!(!n.is_empty(), "give the environment a name");
            let root = chosen
                .borrow()
                .clone()
                .ok_or_else(|| anyhow::anyhow!("choose a root folder"))?;
            let mut c = ctx.borrow_mut();
            c.config
                .add_environment(Environment::new(&n, &root.display().to_string()))?;
            c.config.active_environment = Some(n.clone());
            c.save_config()
        })();
        match result {
            Ok(()) => {
                d.close();
                done();
            }
            Err(e) => {
                err.set_text(&format!("{e:#}"));
                err.set_visible(true);
            }
        }
    });
    dialog.present(Some(parent));
}

pub fn add_game(parent: &gtk::Widget, ctx: Shared, done: Rc<dyn Fn()>) {
    let env_names: Vec<String> = ctx
        .borrow()
        .config
        .environments
        .iter()
        .map(|e| e.name.clone())
        .collect();
    if env_names.is_empty() {
        // No environment yet: create one first, then come back to the game.
        let p = parent.clone();
        return add_environment(parent, ctx.clone(), move || {
            done();
            add_game(&p, ctx.clone(), done.clone());
        });
    }
    let active = ctx
        .borrow()
        .config
        .default_environment()
        .map(|e| e.name.clone());

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::new();
    let name = adw::EntryRow::builder().title("Name").build();
    let env_model = gtk::StringList::new(&env_names.iter().map(String::as_str).collect::<Vec<_>>());
    let env_row = adw::ComboRow::builder()
        .title("Environment")
        .model(&env_model)
        .build();
    if let Some(i) = active.and_then(|a| env_names.iter().position(|n| *n == a)) {
        env_row.set_selected(i as u32);
    }
    let (folder, chosen) = folder_row(
        "Existing folder",
        "Optional: adopt a folder you already have",
        parent,
    );
    let universe = adw::EntryRow::builder()
        .title("Universe ID (optional)")
        .input_purpose(gtk::InputPurpose::Digits)
        .build();
    let place = adw::EntryRow::builder()
        .title("Place ID (optional)")
        .input_purpose(gtk::InputPurpose::Digits)
        .build();
    for w in [
        name.upcast_ref::<gtk::Widget>(),
        env_row.upcast_ref(),
        folder.upcast_ref(),
        universe.upcast_ref(),
        place.upcast_ref(),
    ] {
        group.add(w);
    }
    let err = error_label();
    body.append(&group);
    body.append(&err);
    let (dialog, ok) = frame("New game", body.upcast_ref(), "Add");
    let d = dialog.clone();
    ok.connect_clicked(move |_| {
        let parse = |e: &adw::EntryRow, what: &str| -> anyhow::Result<Option<i64>> {
            let t = e.text().trim().to_string();
            if t.is_empty() {
                return Ok(None);
            }
            t.parse::<i64>()
                .map(Some)
                .map_err(|_| anyhow::anyhow!("{what} must be a number"))
        };
        let result = (|| -> anyhow::Result<()> {
            let c = ctx.borrow();
            games::add(
                &c.db,
                &c.config,
                games::NewGame {
                    name: name.text().to_string(),
                    environment: env_names.get(env_row.selected() as usize).cloned(),
                    folder: chosen.borrow().clone(),
                    universe_id: parse(&universe, "Universe ID")?,
                    place_id: parse(&place, "Place ID")?,
                    ..Default::default()
                },
            )?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                d.close();
                done();
            }
            Err(e) => {
                err.set_text(&format!("{e:#}"));
                err.set_visible(true);
            }
        }
    });
    dialog.present(Some(parent));
}

/// Registers every subfolder of a chosen folder as a game of the active environment.
pub fn import_games(parent: &gtk::Widget, ctx: Shared, toast: impl Fn(String) + 'static) {
    let dialog = gtk::FileDialog::builder()
        .title("Folder containing your games")
        .modal(true)
        .build();
    let win = parent.root().and_downcast::<gtk::Window>();
    dialog.select_folder(win.as_ref(), gio::Cancellable::NONE, move |res| {
        let Some(dir) = res.ok().and_then(|f| f.path()) else {
            return;
        };
        let c = ctx.borrow();
        let mut added = 0;
        let mut skipped = 0;
        let mut entries: Vec<_> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .collect(),
            Err(e) => return toast(format!("Cannot read {}: {e}", dir.display())),
        };
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('_') || n.starts_with('.') {
                continue;
            }
            let new = games::NewGame {
                name: n,
                folder: Some(e.path()),
                ..Default::default()
            };
            match games::add(&c.db, &c.config, new) {
                Ok(_) => added += 1,
                Err(_) => skipped += 1,
            }
        }
        drop(c);
        toast(format!("{added} game(s) added, {skipped} skipped"));
    });
}
