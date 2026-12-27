//! "Add a game": one dialog for every way a game reaches RoVibe — a new game, a game already on Roblox
//! (its link, optionally with its place file), a place file saved from Studio, or folders you already have.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::games;

use crate::dialogs::{Shared, add_environment, import_games};
use crate::studio_page::run_rovibe;

/// Called with a message for the user once a game was added (the window refreshes).
pub type Done = Rc<dyn Fn(String)>;

fn err_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("error");
    l.set_wrap(true);
    l.set_xalign(0.0);
    l.set_visible(false);
    l
}

fn hint(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_xalign(0.0);
    l.add_css_class("dim-label");
    l
}

/// A row with a "Choose…" button: a folder, or a place file.
pub fn pick_row(
    title: &str,
    subtitle: &str,
    place_file: bool,
    on_pick: impl Fn(&std::path::Path) + 'static,
) -> (adw::ActionRow, Rc<RefCell<Option<PathBuf>>>) {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    let chosen: Rc<RefCell<Option<PathBuf>>> = Rc::default();
    let button = gtk::Button::with_label(tr!("Choose…"));
    button.set_valign(gtk::Align::Center);
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    let on_pick = Rc::new(on_pick);
    let (r, c) = (row.clone(), chosen.clone());
    button.connect_clicked(move |b| {
        let fd = gtk::FileDialog::builder().modal(true).build();
        let win = b.root().and_downcast::<gtk::Window>();
        let (r, c, on_pick) = (r.clone(), c.clone(), on_pick.clone());
        let take = move |res: Result<gio::File, glib::Error>| {
            if let Some(path) = res.ok().and_then(|f| f.path()) {
                r.set_subtitle(&rovibe_core::util::display_path(&path));
                on_pick(&path);
                *c.borrow_mut() = Some(path);
            }
        };
        if place_file {
            fd.set_title(tr!("Place file saved from Studio"));
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(tr!("Roblox places (.rbxl, .rbxlx)")));
            filter.add_suffix("rbxl");
            filter.add_suffix("rbxlx");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            fd.set_filters(Some(&filters));
            fd.open(win.as_ref(), gio::Cancellable::NONE, take);
        } else {
            fd.set_title(tr!("Choose a folder"));
            fd.select_folder(win.as_ref(), gio::Cancellable::NONE, take);
        }
    });
    (row, chosen)
}

/// A file or folder name as a game name: `boat_race-v2.rbxl` → `boat race v2`.
fn name_from(p: &std::path::Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().replace(['_', '-'], " "))
        .unwrap_or_default()
        .trim()
        .to_string()
}

struct Form {
    page: adw::NavigationPage,
    group: adw::PreferencesGroup,
    body: gtk::Box,
    ok: gtk::Button,
    err: gtk::Label,
    spinner: gtk::Spinner,
}

fn form(title: &str, intro: &str, action: &str) -> Form {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.append(&hint(intro));
    let group = adw::PreferencesGroup::new();
    body.append(&group);
    let err = err_label();
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label(action);
    ok.add_css_class("suggested-action");
    header.pack_end(&ok);
    header.pack_end(&spinner);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 12);
    inner.append(&body);
    inner.append(&err);
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(
                &adw::Clamp::builder()
                    .child(&inner)
                    .margin_top(12)
                    .margin_bottom(18)
                    .margin_start(12)
                    .margin_end(12)
                    .build(),
            )
            .build(),
    ));
    let page = adw::NavigationPage::builder()
        .title(title)
        .child(&view)
        .build();
    Form {
        page,
        group,
        body,
        ok,
        err,
        spinner,
    }
}

impl Form {
    fn busy(&self, on: bool) {
        self.ok.set_sensitive(!on);
        self.spinner.set_visible(on);
        if on {
            self.spinner.start();
            self.err.set_visible(false);
        } else {
            self.spinner.stop();
        }
    }

    fn fail(&self, msg: &str) {
        self.busy(false);
        self.err.set_text(msg);
        self.err.set_visible(true);
    }
}

/// What the user typed in the link row: (place, universe), resolved off the UI thread.
pub fn with_link(link: String, then: impl FnOnce(Result<Option<(i64, i64)>, String>) + 'static) {
    if link.trim().is_empty() {
        return then(Ok(None));
    }
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(move || rovibe_core::places::resolve_link(&link))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the lookup stopped")));
        then(r.map(Some).map_err(|e| format!("{e:#}")));
    });
}

/// When a link gives no IDs.
pub const LINK_HELP: &str = tr_noop!(
    "Paste the game's page (roblox.com/games/…), its Creator Hub page \
    (create.roblox.com › Creations › the experience), its place ID or its experience (universe) ID"
);

pub fn link_row(optional: bool) -> adw::EntryRow {
    adw::EntryRow::builder()
        .title(if optional {
            tr!("Roblox link, place or experience ID (optional)")
        } else {
            tr!("Roblox link, place or experience ID")
        })
        .build()
}

pub fn add_game(parent: &gtk::Widget, ctx: Shared, done: Done) {
    let envs: Vec<String> = ctx
        .borrow()
        .config
        .environments
        .iter()
        .map(|e| e.name.clone())
        .collect();
    if envs.is_empty() {
        // No environment yet: create one first (where games are saved), then come back.
        let p = parent.clone();
        let d = done.clone();
        return add_environment(parent, ctx.clone(), move || {
            d(tr!("Environment created").into());
            add_game(&p, ctx.clone(), d.clone());
        });
    }
    let active = ctx
        .borrow()
        .config
        .default_environment()
        .map(|e| e.name.clone());
    // The environment the game goes to: the active one, or the one picked on the first page.
    let env: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(active.clone()));

    let nav = adw::NavigationView::new();
    let dialog = adw::Dialog::builder()
        .title(tr!("Add a game"))
        .content_width(560)
        .content_height(560)
        .child(&nav)
        .build();

    // ---------------------------------------------------------------- the choice
    let choices = adw::PreferencesGroup::new();
    if envs.len() > 1 {
        let model = gtk::StringList::new(&envs.iter().map(String::as_str).collect::<Vec<_>>());
        let row = adw::ComboRow::builder()
            .title(tr!("Environment"))
            .subtitle(tr!("Where the game's files are saved"))
            .model(&model)
            .build();
        if let Some(i) = active.and_then(|a| envs.iter().position(|n| *n == a)) {
            row.set_selected(i as u32);
        }
        let (e, envs) = (env.clone(), envs.clone());
        row.connect_selected_notify(move |r| {
            *e.borrow_mut() = envs.get(r.selected() as usize).cloned();
        });
        choices.add(&row);
    }
    let choice = |title: &str, sub: &str, icon: &str| {
        let r = adw::ActionRow::builder()
            .title(title)
            .subtitle(sub)
            .activatable(true)
            .build();
        r.add_prefix(&gtk::Image::from_icon_name(icon));
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        choices.add(&r);
        r
    };
    let c_roblox = choice(
        tr!("A game already on Roblox"),
        tr!(
            "Its link gives its IDs (stats, saved versions). Its code comes from a place file saved in Studio."
        ),
        "web-browser-symbolic",
    );
    let c_file = choice(
        tr!("A place file (.rbxl / .rbxlx)"),
        tr!(
            "Saved from Studio: its scripts become a Rojo project agents can edit, the rest becomes its world file."
        ),
        "document-open-symbolic",
    );
    let c_folder = choice(
        tr!("Folders I already have"),
        tr!("A game's folder (assets, code…), or a folder holding several games."),
        "folder-symbolic",
    );
    let c_new = choice(
        tr!("A new game"),
        tr!("Start from nothing: RoVibe creates its folders."),
        "list-add-symbolic",
    );
    let root_body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    root_body.append(&hint(tr!(
        "Where is the game today? RoVibe never moves, changes or publishes what you already have."
    )));
    root_body.append(&choices);
    let root_view = adw::ToolbarView::new();
    root_view.add_top_bar(&adw::HeaderBar::new());
    root_view.set_content(Some(
        &adw::Clamp::builder()
            .child(&root_body)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .build(),
    ));
    nav.add(
        &adw::NavigationPage::builder()
            .title(tr!("Add a game"))
            .child(&root_view)
            .build(),
    );

    // After "A new game": open the game design interview (its switch).
    let then_gdd: Rc<std::cell::Cell<bool>> = Rc::default();
    // The language picked on "A new game" (none on the other pages: the code there decides).
    let new_language: Rc<std::cell::Cell<Option<&'static str>>> = Rc::default();
    // Adds a game from fields; `place_file` → import (scripts + world) through `rovibe game import-place`.
    let finish = {
        let (ctx, done, dialog, env) = (ctx.clone(), done.clone(), dialog.clone(), env.clone());
        let (then_gdd, parent) = (then_gdd.clone(), parent.clone());
        let new_language = new_language.clone();
        Rc::new(
            move |f: &Form,
                  name: String,
                  ids: Option<(i64, i64)>,
                  folder: Option<PathBuf>,
                  place_file: Option<PathBuf>,
                  docs: Vec<PathBuf>| {
                if name.trim().is_empty() {
                    return f.fail(tr!("Give the game a name"));
                }
                let place_file_none = place_file.is_none() && folder.is_none();
                if let Some(file) = place_file {
                    let mut args: Vec<String> = vec![
                        "game".into(),
                        "import-place".into(),
                        file.display().to_string(),
                        "--name".into(),
                        name.trim().into(),
                    ];
                    if let Some(e) = env.borrow().clone() {
                        args.extend(["--env".into(), e]);
                    }
                    for d in &docs {
                        args.extend(["--doc".into(), d.display().to_string()]);
                    }
                    if let Some((p, u)) = ids {
                        args.extend([
                            "--place".into(),
                            p.to_string(),
                            "--universe".into(),
                            u.to_string(),
                        ]);
                    }
                    f.busy(true);
                    let (done, dialog, err, ok, sp) = (
                        done.clone(),
                        dialog.clone(),
                        f.err.clone(),
                        f.ok.clone(),
                        f.spinner.clone(),
                    );
                    return run_rovibe(args, move |r| {
                        sp.stop();
                        sp.set_visible(false);
                        ok.set_sensitive(true);
                        match r {
                            Ok(v) => {
                                let n = v["report"]["scripts_extracted"].as_u64().unwrap_or(0);
                                dialog.close();
                                done(tr!(
                                    "« {v1} » imported: {n} script(s) in its code folder, the rest in its world file",
                                    v1 = v["game"]["name"].as_str().unwrap_or("game"),
                                    n
                                ));
                            }
                            Err(e) => {
                                err.set_text(&e);
                                err.set_visible(true);
                            }
                        }
                    });
                }
                let r = {
                    let c = ctx.borrow();
                    games::add(
                        &c.db,
                        &c.config,
                        games::NewGame {
                            name: name.trim().into(),
                            environment: env.borrow().clone(),
                            folder,
                            universe_id: ids.map(|i| i.1),
                            place_id: ids.map(|i| i.0),
                            ..Default::default()
                        },
                    )
                };
                // The game exists: its project failing to be written must not undo it.
                let lang_err = match (&r, new_language.take()) {
                    (Ok(g), Some(l)) => {
                        let c = ctx.borrow();
                        rovibe_core::langsetup::choose(&c.db, &c.config, g, l)
                            .err()
                            .map(|e| {
                                tr!(
                                    " — its code folder was not set up: {e}",
                                    e = format!("{:#}", e)
                                )
                            })
                    }
                    _ => None,
                };
                // The game exists: its documents failing to copy must not undo it.
                let docs_err = match &r {
                    Ok(g) if !docs.is_empty() => {
                        let c = ctx.borrow();
                        rovibe_core::docs::add(Some(&c.db), &c.config, g, &docs)
                            .err()
                            .map(|e| {
                                tr!(
                                    " — its documents were not all copied: {e}",
                                    e = format!("{:#}", e)
                                )
                            })
                    }
                    _ => None,
                };
                match r {
                    Ok(g) => {
                        dialog.close();
                        // Only "A new game" asks for it (no folder, link or place file).
                        if then_gdd.get() && place_file_none && ids.is_none() {
                            let win = parent.root().and_downcast::<gtk::Window>();
                            crate::gdd_window::open(win.as_ref(), ctx.clone(), &g.slug);
                        }
                        let msg = if g.place_id.is_some() && place_file_none {
                            tr!(
                                "« {name} » added with its Roblox IDs, without its code: import a place file from its menu (⋯ › Edit…)",
                                name = g.name
                            )
                        } else {
                            tr!("« {name} » added", name = g.name)
                        };
                        done(
                            msg + lang_err.as_deref().unwrap_or("")
                                + docs_err.as_deref().unwrap_or(""),
                        );
                    }
                    Err(e) => f.fail(&format!("{e:#}")),
                }
            },
        )
    };

    // ---------------------------------------------------------------- already on Roblox
    {
        let f = Rc::new(form(
            tr!("A game already on Roblox"),
            tr!(
                "Paste the game's link (its page on roblox.com or on the Creator Hub) or its ID: RoVibe finds its \
             place and experience IDs, used for stats and saved versions.\n\n\
             The link does not bring the game's code: Roblox does not hand out a game's files. For agents to \
             see every script (server included) and the map, give a copy of the place: open the game in \
             Studio, then File › Save to File As… (.rbxl). You can also add it later from the game's menu."
            ),
            tr!("Add"),
        ));
        let link = link_row(false);
        let name = adw::EntryRow::builder()
            .title(tr!("Name in RoVibe"))
            .build();
        crate::dictate::row(&name);
        let n2 = name.clone();
        let (file_row, file) = pick_row(
            tr!("Place file (recommended)"),
            tr!("Without it, agents get no code: the code folder starts empty"),
            true,
            move |p| {
                if n2.text().is_empty() {
                    n2.set_text(&name_from(p));
                }
            },
        );
        f.group.add(&link);
        f.group.add(&name);
        f.group.add(&file_row);
        let (docs_group, docs) = crate::docs_group::pending();
        f.body.append(&docs_group);
        let ff = f.clone();
        let fin = finish.clone();
        f.ok.connect_clicked(move |_| {
            if link.text().trim().is_empty() {
                return ff.fail(tr!("Paste the game's link or its place ID"));
            }
            ff.busy(true);
            let (ff2, fin, name, file, docs) = (
                ff.clone(),
                fin.clone(),
                name.text(),
                file.borrow().clone(),
                docs.borrow().clone(),
            );
            with_link(link.text().to_string(), move |r| match r {
                Ok(ids) => fin(&ff2, name.to_string(), ids, None, file, docs),
                Err(e) => ff2.fail(&format!("{e}. {}", rovibe_core::i18n::tr(LINK_HELP))),
            });
        });
        let (nav2, page) = (nav.clone(), f.page.clone());
        c_roblox.connect_activated(move |_| nav2.push(&page));
    }

    // ---------------------------------------------------------------- place file
    {
        let f = Rc::new(form(
            tr!("Import a place file"),
            tr!(
                "RoVibe copies the place (the original is never changed): its scripts go to the game's code folder \
             as a Rojo project, everything else to its world file, opened in Studio when you work on the map."
            ),
            tr!("Import"),
        ));
        let name = adw::EntryRow::builder()
            .title(tr!("Name in RoVibe"))
            .build();
        crate::dictate::row(&name);
        let n2 = name.clone();
        let (file_row, file) = pick_row(
            tr!("Place file"),
            tr!("In Studio: File › Save to File As…"),
            true,
            move |p| {
                if n2.text().is_empty() {
                    n2.set_text(&name_from(p));
                }
            },
        );
        let link = link_row(true);
        f.group.add(&file_row);
        f.group.add(&name);
        f.group.add(&link);
        f.body.append(&hint(tr!(
            "Add the link if the game is published: stats and saved versions use it."
        )));
        let (docs_group, docs) = crate::docs_group::pending();
        f.body.append(&docs_group);
        let ff = f.clone();
        let fin = finish.clone();
        f.ok.connect_clicked(move |_| {
            let Some(path) = file.borrow().clone() else {
                return ff.fail(tr!("Choose the place file"));
            };
            ff.busy(true);
            let (ff2, fin, name, docs) =
                (ff.clone(), fin.clone(), name.text(), docs.borrow().clone());
            with_link(link.text().to_string(), move |r| match r {
                Ok(ids) => fin(&ff2, name.to_string(), ids, None, Some(path), docs),
                Err(e) => ff2.fail(&format!("{e}. {}", rovibe_core::i18n::tr(LINK_HELP))),
            });
        });
        let (nav2, page) = (nav.clone(), f.page.clone());
        c_file.connect_activated(move |_| nav2.push(&page));
    }

    // ---------------------------------------------------------------- folders
    {
        let f = Rc::new(form(
            tr!("Folders I already have"),
            tr!(
                "One game: pick its folder, RoVibe uses it as the game's folder and creates what is missing inside. \
             Nothing is moved or deleted."
            ),
            tr!("Add"),
        ));
        let name = adw::EntryRow::builder()
            .title(tr!("Name in RoVibe"))
            .build();
        crate::dictate::row(&name);
        let n2 = name.clone();
        let (folder_row, folder) = pick_row(
            tr!("Game folder"),
            tr!("Assets, code, worlds…"),
            false,
            move |p| {
                if n2.text().is_empty() {
                    n2.set_text(&name_from(p));
                }
            },
        );
        let link = link_row(true);
        f.group.add(&folder_row);
        f.group.add(&name);
        f.group.add(&link);
        let (docs_group, docs) = crate::docs_group::pending();
        f.body.append(&docs_group);
        let many = adw::PreferencesGroup::builder()
            .title(tr!("Several games at once"))
            .description(tr!("Every subfolder of the folder you pick becomes a game (names starting with _ or . are skipped)."))
            .build();
        let many_row = adw::ActionRow::builder()
            .title(tr!("A folder holding several games…"))
            .activatable(true)
            .build();
        many_row.add_suffix(&gtk::Image::from_icon_name("folder-open-symbolic"));
        many.add(&many_row);
        f.body.append(&many);
        let ff = f.clone();
        let fin = finish.clone();
        f.ok.connect_clicked(move |_| {
            let Some(dir) = folder.borrow().clone() else {
                return ff.fail(tr!("Choose the game's folder"));
            };
            ff.busy(true);
            let (ff2, fin, name, docs) =
                (ff.clone(), fin.clone(), name.text(), docs.borrow().clone());
            with_link(link.text().to_string(), move |r| match r {
                Ok(ids) => fin(&ff2, name.to_string(), ids, Some(dir), None, docs),
                Err(e) => ff2.fail(&format!("{e}. {}", rovibe_core::i18n::tr(LINK_HELP))),
            });
        });
        let (ctx2, done2, dialog2) = (ctx.clone(), done.clone(), dialog.clone());
        many_row.connect_activated(move |r| {
            let done3 = done2.clone();
            let d = dialog2.clone();
            import_games(r.upcast_ref(), ctx2.clone(), move |msg| {
                d.close();
                done3(msg);
            });
        });
        let (nav2, page) = (nav.clone(), f.page.clone());
        c_folder.connect_activated(move |_| nav2.push(&page));
    }

    // ---------------------------------------------------------------- new
    {
        let f = Rc::new(form(
            tr!("A new game"),
            tr!(
                "RoVibe creates the game's folders in its environment. Add the Roblox link once it is published. \
             Give its agents your game design document and other references below: they read them before they build."
            ),
            tr!("Create"),
        ));
        let name = adw::EntryRow::builder().title(tr!("Name")).build();
        crate::dictate::row(&name);
        f.group.add(&name);
        // Same order as the list below.
        const CODES: [&str; 2] = [rovibe_core::langsetup::DEFAULT_LANGUAGE, "luau"];
        let language_row = adw::ComboRow::builder()
            .title(tr!("Language of the code"))
            .subtitle(tr!(
                "What its agents write. RoVibe sets up the TypeScript project; it needs Node.js"
            ))
            .model(&gtk::StringList::new(&["TypeScript (roblox-ts)", "Luau"]))
            .build();
        f.group.add(&language_row);
        let gdd_row = adw::SwitchRow::builder()
            .title(tr!("Build its game design document with the AI"))
            .subtitle(
                tr!("Next: guided questions (typed or dictated), ideas and reviews from the AI, then a complete \
                 document its agents read. Later from the game's menu › Game design document…"),
            )
            .active(true)
            .build();
        f.group.add(&gdd_row);

        let (docs_group, docs) = crate::docs_group::pending();
        f.body.append(&docs_group);
        let ff = f.clone();
        let fin = finish.clone();
        let then_gdd = then_gdd.clone();
        f.ok.connect_clicked(move |_| {
            then_gdd.set(gdd_row.is_active());
            new_language.set(CODES.get(language_row.selected() as usize).copied());
            fin(
                &ff,
                name.text().to_string(),
                None,
                None,
                None,
                docs.borrow().clone(),
            )
        });
        let (nav2, page) = (nav.clone(), f.page.clone());
        c_new.connect_activated(move |_| nav2.push(&page));
    }

    dialog.present(Some(parent));
    // Screenshot hook: open one of the paths directly.
    if let Ok(p) = std::env::var("ROVIBE_ADD_GAME_DIALOG") {
        let row = match p.as_str() {
            "roblox" => Some(&c_roblox),
            "file" => Some(&c_file),
            "folder" => Some(&c_folder),
            "new" => Some(&c_new),
            _ => None,
        };
        if let Some(r) = row {
            r.emit_by_name::<()>("activated", &[]);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_from_files() {
        assert_eq!(
            super::name_from(std::path::Path::new("/x/boat_race-v2.rbxl")),
            "boat race v2"
        );
    }
}
