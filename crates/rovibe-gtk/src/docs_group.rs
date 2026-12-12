//! "Context documents": game design documents, story, art direction… given to a game's agents. Two
//! forms of the same group: one that only collects files (the "Add a game" dialog, before the game
//! exists), and one that adds and removes them right away (the game's own dialog).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rovibe_core::{docs, games};

use crate::dialogs::Shared;

pub const TITLE: &str = tr_noop!("Context documents");

const DESCRIPTION: &str = tr_noop!(
    "Game design document, story, art direction, references… The game's agents get \
    the list when they start and read the ones their task needs. Markdown, text, PDF and images are read \
    as is; convert Word or OpenDocument files to PDF. Drop files here or add them."
);

/// Files dropped on `w` (from a file manager) go to `take`.
fn accept_drops(w: &impl IsA<gtk::Widget>, take: impl Fn(Vec<PathBuf>) + 'static) {
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop.connect_drop(move |_, v, _, _| {
        let Ok(list) = v.get::<gdk::FileList>() else {
            return false;
        };
        let paths: Vec<PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
        if paths.is_empty() {
            return false;
        }
        take(paths);
        true
    });
    w.add_controller(drop);
}

/// A file chooser for several documents.
fn pick(from: &gtk::Widget, take: impl Fn(Vec<PathBuf>) + 'static) {
    let d = gtk::FileDialog::builder()
        .title(tr!("Context documents for the game's agents"))
        .modal(true)
        .build();
    let win = from.root().and_downcast::<gtk::Window>();
    d.open_multiple(win.as_ref(), gio::Cancellable::NONE, move |r| {
        let Ok(list) = r else { return };
        let paths: Vec<PathBuf> = (0..list.n_items())
            .filter_map(|i| list.item(i).and_downcast::<gio::File>())
            .filter_map(|f| f.path())
            .collect();
        if !paths.is_empty() {
            take(paths);
        }
    });
}

fn add_button() -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text(tr!("Add documents…"))
        .valign(gtk::Align::Center)
        .build();
    b.add_css_class("flat");
    b
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .valign(gtk::Align::Center)
        .build();
    b.add_css_class("flat");
    b
}

fn doc_subtitle(p: &Path, bytes: Option<u64>) -> String {
    let mut s = bytes.map(docs::human_size).unwrap_or_default();
    if !docs::is_readable(p) {
        if !s.is_empty() {
            s.push_str(" · ");
        }
        s.push_str(tr!(
            "agents cannot read this format as is: a PDF or Markdown copy works better"
        ));
    }
    s
}

fn open_file(from: &gtk::Widget, p: &Path) {
    let win = from.root().and_downcast::<gtk::Window>();
    gtk::FileLauncher::new(Some(&gio::File::for_path(p))).launch(
        win.as_ref(),
        gio::Cancellable::NONE,
        |_| {},
    );
}

/// Rows of a group that are redrawn: removed and added again on each change.
#[derive(Default)]
struct Rows(RefCell<Vec<adw::ActionRow>>);

impl Rows {
    fn clear(&self, group: &adw::PreferencesGroup) {
        for r in self.0.borrow_mut().drain(..) {
            group.remove(&r);
        }
    }
    fn push(&self, group: &adw::PreferencesGroup, r: adw::ActionRow) {
        group.add(&r);
        self.0.borrow_mut().push(r);
    }
}

/// For a game that does not exist yet: collects the files to copy once it is added.
pub fn pending() -> (adw::PreferencesGroup, Rc<RefCell<Vec<PathBuf>>>) {
    let group = adw::PreferencesGroup::builder()
        .title(tr!(
            "{TITLE} (optional)",
            TITLE = rovibe_core::i18n::tr(TITLE)
        ))
        .description(rovibe_core::i18n::tr(DESCRIPTION))
        .build();
    let chosen: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
    let rows = Rc::new(Rows::default());

    type Redraw = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let redraw: Redraw = Rc::default();
    let draw: Rc<dyn Fn()> = {
        let (group, chosen, rows, redraw) =
            (group.clone(), chosen.clone(), rows.clone(), redraw.clone());
        Rc::new(move || {
            rows.clear(&group);
            for (i, p) in chosen.borrow().iter().enumerate() {
                let r = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(
                        &p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ))
                    .subtitle(glib::markup_escape_text(&doc_subtitle(
                        p,
                        std::fs::metadata(p)
                            .ok()
                            .filter(|m| m.is_file())
                            .map(|m| m.len()),
                    )))
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name(if p.is_dir() {
                    "folder-symbolic"
                } else {
                    "text-x-generic-symbolic"
                }));
                let rm = icon_button("list-remove-symbolic", tr!("Leave this one out"));
                let (chosen, redraw) = (chosen.clone(), redraw.clone());
                rm.connect_clicked(move |_| {
                    chosen.borrow_mut().remove(i);
                    if let Some(f) = redraw.borrow().clone() {
                        f();
                    }
                });
                r.add_suffix(&rm);
                rows.push(&group, r);
            }
        })
    };
    *redraw.borrow_mut() = Some(draw.clone());

    let take: Rc<dyn Fn(Vec<PathBuf>)> = {
        let (chosen, draw) = (chosen.clone(), draw.clone());
        Rc::new(move |paths: Vec<PathBuf>| {
            {
                let mut c = chosen.borrow_mut();
                for p in paths {
                    if !c.contains(&p) {
                        c.push(p);
                    }
                }
            }
            draw();
        })
    };
    // A row, not only a header button: before anything is chosen the group must say how to add.
    let add = adw::ActionRow::builder()
        .title(tr!("Add documents…"))
        .subtitle(tr!("Or drop files here"))
        .activatable(true)
        .build();
    add.add_prefix(&gtk::Image::from_icon_name("list-add-symbolic"));
    {
        let take = take.clone();
        add.connect_activated(move |r| {
            let take = take.clone();
            pick(r.upcast_ref(), move |p| take(p));
        });
    }
    group.add(&add);
    accept_drops(&group, move |p| take(p));
    (group, chosen)
}

/// For an existing game: lists its documents; adding and removing apply right away (removed ones move
/// to `.rovibe-removed/` in its docs folder, never deleted). `toast` reports errors and changes.
pub fn existing(ctx: Shared, slug: &str, toast: Rc<dyn Fn(String)>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(rovibe_core::i18n::tr(TITLE))
        .description(rovibe_core::i18n::tr(DESCRIPTION))
        .build();
    let rows = Rc::new(Rows::default());
    let slug = slug.to_string();

    let game = {
        let (ctx, slug) = (ctx.clone(), slug.clone());
        move || games::get(&ctx.borrow().db, &slug)
    };
    let folder: Option<PathBuf> = game()
        .ok()
        .and_then(|g| docs::dir(&ctx.borrow().config, &g).ok());

    type Redraw = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let redraw: Redraw = Rc::default();
    let draw: Rc<dyn Fn()> = {
        let (group, rows, redraw, ctx, game, toast) = (
            group.clone(),
            rows.clone(),
            redraw.clone(),
            ctx.clone(),
            game.clone(),
            toast.clone(),
        );
        Rc::new(move || {
            rows.clear(&group);
            let list = game()
                .and_then(|g| docs::list(&ctx.borrow().config, &g))
                .unwrap_or_default();
            if list.is_empty() {
                let r = adw::ActionRow::builder()
                    .title(tr!("No documents yet"))
                    .subtitle(tr!("Add a game design document, a story, references…"))
                    .build();
                r.add_css_class("dim-label");
                rows.push(&group, r);
            }
            for d in list {
                let r = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&d.name))
                    .subtitle(glib::markup_escape_text(&doc_subtitle(
                        &d.path,
                        Some(d.bytes),
                    )))
                    .activatable(true)
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name("text-x-generic-symbolic"));
                let p = d.path.clone();
                r.connect_activated(move |r| open_file(r.upcast_ref(), &p));
                let rm = icon_button("user-trash-symbolic", tr!("Take it away from the agents"));
                let (ctx, game, toast, redraw, name) = (
                    ctx.clone(),
                    game.clone(),
                    toast.clone(),
                    redraw.clone(),
                    d.name.clone(),
                );
                rm.connect_clicked(move |_| {
                    let r = game().and_then(|g| {
                        let c = ctx.borrow();
                        docs::remove(Some(&c.db), &c.config, &g, &name)
                    });
                    toast(match r {
                        Ok(_) => tr!(
                            "« {name} » taken away (kept in the docs folder's .rovibe-removed)",
                            name
                        ),
                        Err(e) => format!("{e:#}"),
                    });
                    if let Some(f) = redraw.borrow().clone() {
                        f();
                    }
                });
                r.add_suffix(&rm);
                rows.push(&group, r);
            }
        })
    };
    *redraw.borrow_mut() = Some(draw.clone());
    draw();

    let take: Rc<dyn Fn(Vec<PathBuf>)> = {
        let (ctx, game, toast, draw) = (ctx.clone(), game.clone(), toast.clone(), draw.clone());
        Rc::new(move |paths: Vec<PathBuf>| {
            let r = game().and_then(|g| {
                let c = ctx.borrow();
                docs::add(Some(&c.db), &c.config, &g, &paths)
            });
            toast(match r {
                Ok(added) => tr!(
                    "{added} document(s) added: the game's next agents get them",
                    added = added.len()
                ),
                Err(e) => format!("{e:#}"),
            });
            draw();
        })
    };
    let suffix = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    if let Some(dir) = folder {
        let open = icon_button("folder-open-symbolic", tr!("Open the docs folder"));
        open.connect_clicked(move |b| {
            if std::fs::create_dir_all(&dir).is_ok() {
                open_file(b.upcast_ref(), &dir);
            }
        });
        suffix.append(&open);
    }
    let add = add_button();
    {
        let take = take.clone();
        add.connect_clicked(move |b| {
            let take = take.clone();
            pick(b.upcast_ref(), move |p| take(p));
        });
    }
    suffix.append(&add);
    group.set_header_suffix(Some(&suffix));
    accept_drops(&group, move |p| take(p));
    group
}
