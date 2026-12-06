//! Publishing to players (plan §8): only here, in the window, by you.
//!
//! The dialog asks for the game's name typed in full and the passphrase of the live-publish key, backs the
//! world up, then uploads it as a Published version. This crate is the only one that defines a version kind
//! other than `Saved`; the `rovibe` binary (CLI, MCP, gateway) does not link it.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::games::{self, Game};
use rovibe_core::places::{self, VersionKind};

use crate::dialogs::Shared;
use crate::live_key;

/// A version players get.
struct Live;

impl VersionKind for Live {
    const PUBLISHED: bool = true;
    const LABEL: &'static str = "published";
    const KEY: &'static str = "live-publish";
}

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    let r = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    r.set_subtitle_selectable(true);
    r
}

pub fn dialog(parent: &gtk::Widget, ctx: Shared, g: Game, toast: Rc<dyn Fn(&str)>) {
    let (paths, cfg) = {
        let c = ctx.borrow();
        (c.paths.clone(), c.config.clone())
    };
    let info = adw::PreferencesGroup::builder()
        .description("Players get this version as soon as Roblox has it. Agents can only upload Saved versions; this is the only place that publishes.")
        .build();
    let file = places::place_file(&cfg, &g, None);
    info.add(&row(
        "Place",
        &g.place_id
            .map(|p| p.to_string())
            .unwrap_or_else(|| "no place id: set it in the game first".into()),
    ));
    info.add(&row(
        "File",
        &match &file {
            Ok((f, size)) => {
                let age = std::fs::metadata(f)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| crate::app::ago(d.as_secs() as i64))
                    .unwrap_or_default();
                format!(
                    "{} · {:.1} MB · saved {age}",
                    f.display(),
                    *size as f64 / 1048576.0
                )
            }
            Err(e) => format!("{e:#}"),
        },
    ));
    let studio_open: bool = ctx
        .borrow()
        .db
        .query_row(
            "SELECT count(*) FROM studio_session WHERE game_id = ?1 AND closed_at IS NULL AND kind = 'world'",
            [g.id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        > 0;
    if studio_open {
        let w = row(
            "Studio has this world open",
            "Unsaved changes in Studio are not in the file: save in Studio (or release the studio lock) first.",
        );
        w.add_css_class("warning");
        info.add(&w);
    }

    let keys = adw::PreferencesGroup::builder()
        .title("Live-publish key")
        .build();
    let has_key = live_key::exists(&paths);
    let new_key = adw::PasswordEntryRow::builder()
        .title("Open Cloud key that can publish")
        .build();
    let pass = adw::PasswordEntryRow::builder()
        .title(if has_key {
            "Passphrase of the live-publish key"
        } else {
            "Choose a passphrase (8 characters or more)"
        })
        .build();
    let pass2 = adw::PasswordEntryRow::builder()
        .title("Passphrase again")
        .build();
    if has_key {
        keys.set_description(Some(
            "Stored encrypted; the passphrase unlocks it for this publish only.",
        ));
        keys.add(&pass);
        let forget = gtk::Button::with_label("Forget the key");
        forget.add_css_class("flat");
        let p = paths.clone();
        let t = toast.clone();
        forget.connect_clicked(move |b| {
            let _ = live_key::remove(&p);
            b.set_sensitive(false);
            t("Live-publish key forgotten: close and reopen this dialog to give a new one");
        });
        keys.set_header_suffix(Some(&forget));
    } else {
        keys.set_description(Some(
            "Create it on create.roblox.com › Open Cloud › API Keys from your own account (group keys cannot \
             publish): add the universe system with the publish operation and the universe-places system with \
             write, for this experience. RoVibe keeps it only encrypted with your passphrase.",
        ));
        keys.add(&new_key);
        keys.add(&pass);
        keys.add(&pass2);
    }

    let confirm_group = adw::PreferencesGroup::new();
    let confirm = adw::EntryRow::builder()
        .title(format!("Type « {} » to confirm", g.name))
        .build();
    confirm_group.add(&confirm);
    let err = gtk::Label::new(None);
    err.add_css_class("error");
    err.set_wrap(true);
    err.set_visible(false);
    let spinner = gtk::Spinner::new();

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.append(&info);
    body.append(&keys);
    body.append(&confirm_group);
    body.append(&err);
    body.append(&spinner);

    let d = adw::Dialog::builder()
        .title(format!("Publish « {} » to players", g.name))
        .content_width(560)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label("Publish");
    ok.add_css_class("destructive-action");
    ok.set_sensitive(false);
    header.pack_end(&ok);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(
        &adw::Clamp::builder()
            .child(&body)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .build(),
    ));
    d.set_child(Some(&view));

    // The button only wakes up once the name is typed exactly and a passphrase is given.
    let can = file.is_ok() && g.place_id.is_some();
    let update = {
        let (ok, confirm, pass, name) = (ok.clone(), confirm.clone(), pass.clone(), g.name.clone());
        move || ok.set_sensitive(can && confirm.text() == name && !pass.text().is_empty())
    };
    let u = update.clone();
    confirm.connect_changed(move |_| u());
    let u = update.clone();
    pass.connect_changed(move |_| u());

    let dd = d.clone();
    ok.connect_clicked(move |b| {
        let fail = |m: String| {
            err.set_text(&m);
            err.set_visible(true);
        };
        let passphrase = pass.text().to_string();
        if !has_key {
            if passphrase != pass2.text().as_str() {
                return fail("The two passphrases differ".into());
            }
            if let Err(e) = live_key::save(&paths, new_key.text().as_str(), &passphrase) {
                return fail(format!("{e:#}"));
            }
        }
        let key = match live_key::unlock(&paths, &passphrase) {
            Ok(k) => k,
            Err(e) => return fail(format!("{e:#}")),
        };
        err.set_visible(false);
        b.set_sensitive(false);
        spinner.start();
        // A copy of the world as it is published.
        let backup = {
            let c = ctx.borrow();
            rovibe_core::worlds::backup(&c.db, &c.config, &g, rovibe_core::util::now())
        };
        let (cfg, g2) = (cfg.clone(), g.clone());
        let (ctx, g, toast, dd, b, err, spinner) = (
            ctx.clone(),
            g.clone(),
            toast.clone(),
            dd.clone(),
            b.clone(),
            err.clone(),
            spinner.clone(),
        );
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || places::upload::<Live>(&cfg, &g2, None, &key))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the upload thread stopped")));
            spinner.stop();
            let c = ctx.borrow();
            match r {
                Ok(u) => {
                    let mut detail = serde_json::to_value(&u).unwrap_or_default();
                    if let Ok(bk) = &backup {
                        detail["backup"] = serde_json::json!(bk.path);
                    }
                    let _ = rovibe_core::journal::log(
                        &c.db,
                        "user",
                        Some(g.id),
                        "place.published",
                        &detail,
                    );
                    toast(&format!(
                        "« {} » published: version {}",
                        g.name,
                        u.version.as_deref().unwrap_or("?")
                    ));
                    dd.close();
                }
                Err(e) => {
                    let _ = rovibe_core::journal::log(
                        &c.db,
                        "user",
                        Some(g.id),
                        "place.publish_failed",
                        &serde_json::json!({ "error": format!("{e:#}") }),
                    );
                    err.set_text(&format!("{e:#}"));
                    err.set_visible(true);
                    b.set_sensitive(true);
                }
            }
        });
    });
    d.present(Some(parent));
}

/// The selected game, for the window's Publish action.
pub fn game(ctx: &Shared, slug: &str) -> Option<Game> {
    games::get(&ctx.borrow().db, slug).ok()
}
