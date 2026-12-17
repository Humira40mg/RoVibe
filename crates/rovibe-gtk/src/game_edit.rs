//! A game's own dialog, from its menu in the sidebar: rename it, give its Roblox link, move its folder,
//! add or remove its context documents, bring its scripts and world in from a place file, or remove it
//! from RoVibe (files are kept).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::games;

use crate::add_game::{Done, LINK_HELP, link_row, pick_row, with_link};
use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

fn ids_text(g: &games::Game) -> String {
    match (g.place_id, g.universe_id) {
        (Some(p), Some(u)) => tr!("Place {p} · experience {u}", p, u),
        (Some(p), None) => tr!("Place {p}", p),
        (None, Some(u)) => tr!("Experience {u}", u),
        (None, None) => tr!("Not linked to Roblox yet").into(),
    }
}

/// What the code folder holds, in words.
fn code_state(code: Option<&PathBuf>) -> (String, bool) {
    let Some(code) = code else {
        return (tr!("No code folder").into(), false);
    };
    let src = code.join("src");
    let n = std::fs::read_dir(&src).map(|d| d.count()).unwrap_or(0);
    let shown = rovibe_core::util::display_path(code);
    if n > 0 || code.join("default.project.json").exists() {
        (tr!("{shown} — has code", shown), true)
    } else {
        (tr!("{shown} — no code yet", shown), false)
    }
}

pub fn edit_game(parent: &gtk::Widget, ctx: Shared, slug: &str, done: Done) {
    let g = match games::get(&ctx.borrow().db, slug) {
        Ok(g) => g,
        Err(e) => return done(format!("{e:#}")),
    };
    let (folders, world) = {
        let c = ctx.borrow();
        (
            games::folders(&c.config, &g),
            games::world_file(&c.config, &g),
        )
    };

    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);

    // ------------------------------------------------------------ the game
    let about = adw::PreferencesGroup::builder().title(tr!("Game")).build();
    let name = adw::EntryRow::builder()
        .title(tr!("Name"))
        .text(&g.name)
        .build();
    crate::dictate::row(&name);
    let link = link_row(true);
    let ids = adw::ActionRow::builder()
        .title(tr!("On Roblox"))
        .subtitle(ids_text(&g))
        .build();
    ids.add_css_class("property");
    let game_dir = folders.get("game").cloned();
    let (folder_row, folder) = pick_row(
        tr!("Game folder"),
        &game_dir
            .as_deref()
            .map(rovibe_core::util::display_path)
            .unwrap_or_default(),
        false,
        |_| {},
    );
    let open = gtk::Button::from_icon_name("folder-open-symbolic");
    open.set_tooltip_text(Some(tr!("Open the folder")));
    open.add_css_class("flat");
    open.set_valign(gtk::Align::Center);
    if let Some(dir) = game_dir.clone() {
        open.connect_clicked(move |b| {
            let win = b.root().and_downcast::<gtk::Window>();
            gtk::FileLauncher::new(Some(&gio::File::for_path(&dir))).launch(
                win.as_ref(),
                gio::Cancellable::NONE,
                |_| {},
            );
        });
    }
    folder_row.add_suffix(&open);

    // Its colour: on its tiles, tabs and sidebar row. `Some(None)`: back to automatic.
    let chosen_color: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    let color_row = adw::ActionRow::builder()
        .title(tr!("Colour"))
        .subtitle(if g.color.is_some() {
            tr!("Its tiles, tabs and sidebar row wear it")
        } else {
            tr!("Automatic. Its tiles, tabs and sidebar row wear it")
        })
        .build();
    let color_btn = gtk::ColorDialogButton::new(Some(
        gtk::ColorDialog::builder()
            .title(tr!("Colour of the game"))
            .with_alpha(false)
            .build(),
    ));
    color_btn.set_valign(gtk::Align::Center);
    color_btn.set_rgba(&gtk::gdk::RGBA::parse(g.color()).unwrap_or(gtk::gdk::RGBA::BLUE));
    let auto = gtk::Button::with_label(tr!("Automatic"));
    auto.add_css_class("flat");
    auto.set_valign(gtk::Align::Center);
    auto.set_tooltip_text(Some(tr!("RoVibe's colour for this game")));
    {
        let (chosen, row) = (chosen_color.clone(), color_row.clone());
        color_btn.connect_rgba_notify(move |b| {
            let c = b.rgba();
            let hex = format!(
                "#{:02x}{:02x}{:02x}",
                (c.red() * 255.0).round() as u8,
                (c.green() * 255.0).round() as u8,
                (c.blue() * 255.0).round() as u8
            );
            *chosen.borrow_mut() = Some(Some(hex));
            row.set_subtitle(tr!("Its tiles, tabs and sidebar row wear it"));
        });
        let (chosen, row, btn, id) = (
            chosen_color.clone(),
            color_row.clone(),
            color_btn.clone(),
            g.id,
        );
        auto.connect_clicked(move |_| {
            btn.set_rgba(
                &gtk::gdk::RGBA::parse(games::auto_color(id)).unwrap_or(gtk::gdk::RGBA::BLUE),
            );
            *chosen.borrow_mut() = Some(None);
            row.set_subtitle(tr!("Automatic. Its tiles, tabs and sidebar row wear it"));
        });
    }
    color_row.add_suffix(&auto);
    color_row.add_suffix(&color_btn);
    about.add(&name);
    about.add(&ids);
    about.add(&link);
    about.add(&folder_row);
    about.add(&color_row);
    body.append(&about);

    // ------------------------------------------------------------ context documents (applied at once)
    let toasts = adw::ToastOverlay::new();
    let toast: Rc<dyn Fn(String)> = {
        let t = toasts.clone();
        Rc::new(move |m: String| t.add_toast(adw::Toast::new(&glib::markup_escape_text(&m))))
    };
    body.append(&crate::docs_group::existing(ctx.clone(), &g.slug, toast));

    // ------------------------------------------------------------ scripts and world
    let (code_text, has_code) = code_state(folders.get("code"));
    let has_world = world.as_ref().is_some_and(|w| w.exists());
    let code = adw::PreferencesGroup::builder()
        .title(tr!("Scripts and world"))
        .description(
            tr!("The Roblox link does not bring the game's files: Roblox does not hand them out. To give agents \
             every script (server included) and the map, save a copy from Studio (open the game, then \
             File › Save to File As… .rbxl) and import it here."),
        )
        .build();
    let code_row = adw::ActionRow::builder()
        .title(tr!("Code folder"))
        .subtitle(&code_text)
        .build();
    code_row.add_css_class("property");
    code.add(&code_row);
    let world_row = adw::ActionRow::builder()
        .title(tr!("World file"))
        .subtitle(match &world {
            Some(w) if w.exists() => rovibe_core::util::display_path(w),
            Some(w) => tr!(
                "{v1} — not there yet",
                v1 = rovibe_core::util::display_path(w)
            ),
            None => tr!("None").into(),
        })
        .build();
    world_row.add_css_class("property");
    code.add(&world_row);
    let import_row = adw::ActionRow::builder()
        .title(tr!("Import a place file (.rbxl / .rbxlx)…"))
        .subtitle(if has_code || has_world {
            tr!("Not possible here: this game already has code or a world (RoVibe never overwrites them)")
        } else {
            tr!("Scripts → a Rojo project in the code folder, the rest → the world file. The file is copied, never changed.")
        })
        .activatable(!(has_code || has_world))
        .sensitive(!(has_code || has_world))
        .build();
    import_row.add_suffix(&gtk::Image::from_icon_name("document-open-symbolic"));
    code.add(&import_row);
    body.append(&code);

    // ------------------------------------------------------------ remove
    let danger = adw::PreferencesGroup::new();
    let remove = gtk::Button::with_label(tr!("Remove from RoVibe…"));
    remove.add_css_class("destructive-action");
    remove.set_halign(gtk::Align::Start);
    danger.add(&remove);
    body.append(&danger);

    let err = gtk::Label::new(None);
    err.add_css_class("error");
    err.set_wrap(true);
    err.set_xalign(0.0);
    err.set_visible(false);
    body.append(&err);

    let header = adw::HeaderBar::new();
    let save = gtk::Button::with_label(tr!("Save"));
    save.add_css_class("suggested-action");
    header.pack_end(&save);
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    header.pack_end(&spinner);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(
                &adw::Clamp::builder()
                    .child(&body)
                    .margin_top(12)
                    .margin_bottom(18)
                    .margin_start(12)
                    .margin_end(12)
                    .build(),
            )
            .build(),
    ));
    toasts.set_child(Some(&view));
    let dialog = adw::Dialog::builder()
        .title(&g.name)
        .content_width(580)
        .content_height(700)
        .child(&toasts)
        .build();

    let fail = {
        let (err, spinner, save) = (err.clone(), spinner.clone(), save.clone());
        Rc::new(move |m: &str| {
            spinner.stop();
            spinner.set_visible(false);
            save.set_sensitive(true);
            err.set_text(m);
            err.set_visible(!m.is_empty());
        })
    };
    let busy = {
        let (err, spinner, save) = (err.clone(), spinner.clone(), save.clone());
        Rc::new(move || {
            save.set_sensitive(false);
            spinner.set_visible(true);
            spinner.start();
            err.set_visible(false);
        })
    };

    // Save: name, link, folder.
    {
        let (ctx, slug, dialog, done, fail, busy) = (
            ctx.clone(),
            g.slug.clone(),
            dialog.clone(),
            done.clone(),
            fail.clone(),
            busy.clone(),
        );
        save.connect_clicked(move |_| {
            busy();
            let (ctx, slug, dialog, done, fail) = (
                ctx.clone(),
                slug.clone(),
                dialog.clone(),
                done.clone(),
                fail.clone(),
            );
            let new_name = name.text().to_string();
            let new_folder = folder.borrow().clone();
            let new_color = chosen_color.borrow().clone();
            with_link(link.text().to_string(), move |r| {
                let ids = match r {
                    Ok(ids) => ids,
                    Err(e) => return fail(&format!("{e}. {}", rovibe_core::i18n::tr(LINK_HELP))),
                };
                let mut e = games::GameEdit {
                    name: Some(new_name),
                    color: new_color,
                    ..Default::default()
                };
                if let Some((p, u)) = ids {
                    e.place_id = Some(Some(p));
                    e.universe_id = Some(Some(u));
                }
                if let Some(dir) = new_folder {
                    e.folder_overrides
                        .push(("game".into(), Some(dir.display().to_string())));
                }
                let r = games::edit(&ctx.borrow().db, &slug, e);
                match r {
                    Ok(g) => {
                        dialog.close();
                        done(tr!("« {name} » saved", name = g.name));
                    }
                    Err(e) => fail(&format!("{e:#}")),
                }
            });
        });
    }

    // Import a place file into this game.
    {
        let (slug, dialog, done, fail, busy) = (
            g.slug.clone(),
            dialog.clone(),
            done.clone(),
            fail.clone(),
            busy.clone(),
        );
        import_row.connect_activated(move |row| {
            let fd = gtk::FileDialog::builder()
                .title(tr!("Place file saved from Studio"))
                .modal(true)
                .build();
            let filter = gtk::FileFilter::new();
            filter.set_name(Some(tr!("Roblox places (.rbxl, .rbxlx)")));
            filter.add_suffix("rbxl");
            filter.add_suffix("rbxlx");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            fd.set_filters(Some(&filters));
            let win = row.root().and_downcast::<gtk::Window>();
            let (slug, dialog, done, fail, busy) = (
                slug.clone(),
                dialog.clone(),
                done.clone(),
                fail.clone(),
                busy.clone(),
            );
            fd.open(
                win.as_ref(),
                gio::Cancellable::NONE,
                move |res: Result<gio::File, glib::Error>| {
                    let Some(path) = res.ok().and_then(|f| f.path()) else {
                        return;
                    };
                    busy();
                    let args = vec![
                        "game".into(),
                        "import-place".into(),
                        path.display().to_string(),
                        "--into".into(),
                        slug.clone(),
                    ];
                    let (dialog, done, fail) = (dialog.clone(), done.clone(), fail.clone());
                    run_rovibe(args, move |r| match r {
                        Ok(v) => {
                            let n = v["report"]["scripts_extracted"].as_u64().unwrap_or(0);
                            dialog.close();
                            done(tr!("« {v1} »: {n} script(s) imported into its code folder, the rest into its world file", v1 = v["game"]["name"].as_str().unwrap_or("game"), n));
                        }
                        Err(e) => fail(&e),
                    });
                },
            );
        });
    }

    // Remove (after a confirmation).
    {
        let (ctx, g2, dialog, done) = (ctx.clone(), g.clone(), dialog.clone(), done.clone());
        remove.connect_clicked(move |b| {
            confirm_remove(b.upcast_ref(), ctx.clone(), &g2, {
                let (dialog, done) = (dialog.clone(), done.clone());
                Rc::new(move |m: String| {
                    dialog.close();
                    done(m);
                })
            });
        });
    }

    dialog.present(Some(parent));
}

/// Asks, then removes a game from RoVibe. Its files and folders are never deleted.
pub fn confirm_remove(parent: &gtk::Widget, ctx: Shared, g: &games::Game, done: Done) {
    let folder = games::folders(&ctx.borrow().config, g)
        .get("game")
        .map(|p| rovibe_core::util::display_path(p))
        .unwrap_or_default();
    let d = adw::AlertDialog::new(
        Some(&tr!("Remove « {name} » from RoVibe?", name = g.name)),
        Some(&tr!(
            "It leaves the sidebar. Its files stay where they are ({folder}): nothing is deleted on \
             disk, and you can add it again later.",
            folder
        )),
    );
    d.add_responses(&[("cancel", tr!("Cancel")), ("remove", tr!("Remove"))]);
    d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    let slug = g.slug.clone();
    d.connect_response(None, move |_, r| {
        if r != "remove" {
            return;
        }
        let res = games::remove(&ctx.borrow().db, &slug);
        done(match res {
            Ok(g) => tr!("« {name} » removed from RoVibe (files kept)", name = g.name),
            Err(e) => format!("{e:#}"),
        });
    });
    d.present(Some(parent));
}
