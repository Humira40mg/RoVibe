//! "New video": what the video editor is asked for. The user picks the game, what to show, the length and
//! the music (listened to right here), or lets the editor propose musics and wait for the choice. Under
//! it, the videos already made of that game.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::games::Game;
use rovibe_core::tr;
use rovibe_core::video::{self, MusicItem};

use super::{TeamPage, error_label, frame, text_box, text_of};
use crate::dialogs::AgentRequest;

const LENGTHS: [u32; 4] = [15, 30, 45, 60];

/// The music asked for.
#[derive(Debug, Clone, PartialEq, Default)]
enum Pick {
    /// The editor proposes some, the user chooses then.
    #[default]
    Propose,
    Asset(i64, String),
    File(PathBuf),
}

/// What the editor reads.
fn mission(game: &str, format: &str, seconds: u32, show: &str, music: &Pick) -> String {
    let mut t = tr!("Make a presentation video of {game}.", game);
    t.push_str("\n\n");
    t.push_str(&match format {
        "16:9" => tr!(
            "Format: 16:9, for the Roblox game page. Length: about {n} seconds.",
            n = seconds
        ),
        _ => tr!(
            "Format: {format}, for social networks. Length: about {n} seconds.",
            format,
            n = seconds
        ),
    });
    t.push('\n');
    if show.is_empty() {
        t.push_str(tr!(
            "What to show: you pick the gameplay moments that make people want to play."
        ));
    } else {
        t.push_str(&tr!("What to show: {show}", show));
    }
    t.push('\n');
    t.push_str(&match music {
        Pick::Propose => tr!(
            "Music: propose two or three of the game's musics, and wait for my choice before you film."
        )
        .to_string(),
        Pick::Asset(id, name) => tr!("Music: I choose « {name} » (asset {id}).", name, id),
        Pick::File(f) => tr!("Music: I choose this file: {file}", file = f.display()),
    });
    t
}

/// The sound being listened to: one at a time.
type Playing = Rc<RefCell<Option<(gio::Subprocess, gtk::Button)>>>;

fn stop(playing: &Playing) {
    if let Some((p, b)) = playing.borrow_mut().take() {
        p.force_exit();
        b.set_icon_name("media-playback-start-symbolic");
    }
}

fn listen_button(file: PathBuf, playing: &Playing, toast: &Rc<dyn Fn(&str)>) -> gtk::Button {
    let b = gtk::Button::from_icon_name("media-playback-start-symbolic");
    b.add_css_class("flat");
    b.add_css_class("circular");
    b.set_valign(gtk::Align::Center);
    b.set_tooltip_text(Some(tr!("Listen")));
    b.update_property(&[gtk::accessible::Property::Label(tr!("Listen"))]);
    let (playing, toast) = (playing.clone(), toast.clone());
    b.connect_clicked(move |b| {
        let mine = playing.borrow().as_ref().is_some_and(|(_, x)| x == b);
        stop(&playing);
        if mine {
            return;
        }
        match crate::assets_page::play_file(&file) {
            Ok(p) => {
                b.set_icon_name("media-playback-stop-symbolic");
                *playing.borrow_mut() = Some((p.clone(), b.clone()));
                // Back to "listen" at the end of the music.
                let (playing, b) = (playing.clone(), b.clone());
                glib::spawn_future_local(async move {
                    let _ = p.wait_future().await;
                    if playing.borrow().as_ref().is_some_and(|(x, _)| x == &p) {
                        *playing.borrow_mut() = None;
                        b.set_icon_name("media-playback-start-symbolic");
                    }
                });
            }
            Err(e) => toast(&e),
        }
    });
    b
}

fn mmss(s: f64) -> String {
    let s = s.round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// One line that says how a music sounds.
fn about(m: &MusicItem) -> String {
    let mut l: Vec<String> = vec![];
    l.extend(m.seconds.map(mmss));
    l.extend(m.mood.clone());
    l.extend(m.description.as_ref().map(|d| {
        d.lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(90)
            .collect()
    }));
    l.join(" · ")
}

impl TeamPage {
    pub(super) fn video_dialog(self: &Rc<Self>, slug: &str, name: &str, their_games: &[Game]) {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let err = error_label();
        let games: Rc<Vec<Game>> = Rc::new(their_games.to_vec());

        let what = adw::PreferencesGroup::new();
        let names: Vec<&str> = games.iter().map(|g| g.name.as_str()).collect();
        let game_row = adw::ComboRow::builder()
            .title(tr!("Game"))
            .model(&gtk::StringList::new(&names))
            .build();
        // The game shown in the window first.
        let shown = self.game.borrow().clone();
        if let Some(i) = games.iter().position(|g| Some(&g.slug) == shown.as_ref()) {
            game_row.set_selected(i as u32);
        }
        what.add(&game_row);
        let format_row = adw::ComboRow::builder()
            .title(tr!("Where it goes"))
            .model(&gtk::StringList::new(&[
                tr!("Roblox game page (16:9)"),
                tr!("Vertical, for phones (9:16)"),
                tr!("Square (1:1)"),
            ]))
            .build();
        what.add(&format_row);
        let lengths: Vec<String> = LENGTHS
            .iter()
            .map(|n| tr!("about {n} seconds", n))
            .collect();
        let length_row = adw::ComboRow::builder()
            .title(tr!("Length"))
            .model(&gtk::StringList::new(
                &lengths.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
            .selected(1)
            .build();
        what.add(&length_row);
        body.append(&what);

        let show = adw::PreferencesGroup::builder()
            .title(tr!("What to show"))
            .description(tr!(
                "The moments you want to see. Leave it empty and {name} picks the ones that make people want to play.",
                name
            ))
            .build();
        let (moments, moments_frame) = text_box(70);
        show.add(&moments_frame);
        body.append(&show);

        // Rebuilt for each game: its musics, and the videos already made.
        let music_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&music_box);
        body.append(&err);
        let made_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&made_box);
        let pick: Rc<RefCell<Pick>> = Rc::default();
        let playing: Playing = Rc::default();
        let fill: Rc<dyn Fn()> = {
            let (me, games, row, name) = (
                self.clone(),
                games.clone(),
                game_row.clone(),
                name.to_string(),
            );
            let (pick, playing, music_box, made_box) = (
                pick.clone(),
                playing.clone(),
                music_box.clone(),
                made_box.clone(),
            );
            Rc::new(move || {
                stop(&playing);
                *pick.borrow_mut() = Pick::Propose;
                for b in [&music_box, &made_box] {
                    while let Some(c) = b.first_child() {
                        b.remove(&c);
                    }
                }
                let Some(g) = games.get(row.selected() as usize) else {
                    return;
                };
                music_box.append(&me.music_group(g, &name, &pick, &playing));
                if let Some(w) = me.made_group(g) {
                    made_box.append(&w);
                }
            })
        };
        fill();
        {
            let fill = fill.clone();
            game_row.connect_selected_notify(move |_| fill());
        }

        let (dialog, ok) = frame(tr!("New video"), body.upcast_ref(), tr!("Start"));
        {
            let playing = playing.clone();
            dialog.connect_closed(move |_| stop(&playing));
        }
        let blocked = if games.is_empty() {
            Some(tr!("Add a game first.").to_string())
        } else {
            video::ffmpeg().err().map(|_| {
                tr!("ffmpeg is missing on this computer: install it to make videos.").to_string()
            })
        };
        if let Some(b) = blocked {
            err.set_text(&b);
            err.set_visible(true);
            ok.set_sensitive(false);
        }
        let (me, d, slug, name) = (
            self.clone(),
            dialog.clone(),
            slug.to_string(),
            name.to_string(),
        );
        ok.connect_clicked(move |b| {
            let Some(g) = games.get(game_row.selected() as usize) else {
                return;
            };
            let req = AgentRequest {
                game: g.slug.clone(),
                task: mission(
                    &g.name,
                    video::FORMATS[format_row.selected() as usize].0,
                    LENGTHS[length_row.selected() as usize],
                    &text_of(&moments),
                    &pick.borrow(),
                ),
                name: None,
                model: None,
                permission_mode: None,
                employee: Some(slug.clone()),
                mission: None,
                chat: false,
                open: false,
                // Nothing in the game's code changes.
                checks: vec!["none".into()],
            };
            b.set_sensitive(false);
            err.set_visible(false);
            let (me, d, err, b, name) =
                (me.clone(), d.clone(), err.clone(), b.clone(), name.clone());
            (me.act.start.clone())(
                req,
                Rc::new(move |r| match r {
                    Ok(()) => {
                        d.close();
                        (me.act.toast)(&tr!(
                            "{name} starts on the video: click them to talk about it",
                            name = name.as_str()
                        ));
                        me.reload(true);
                    }
                    Err(e) => {
                        err.set_text(&e);
                        err.set_visible(true);
                        b.set_sensitive(true);
                    }
                }),
            );
        });
        dialog.present(Some(&self.root));
    }

    /// The musics to choose from.
    fn music_group(
        self: &Rc<Self>,
        g: &Game,
        name: &str,
        pick: &Rc<RefCell<Pick>>,
        playing: &Playing,
    ) -> gtk::Widget {
        let group = adw::PreferencesGroup::builder()
            .title(tr!("Music"))
            .description(tr!(
                "The cuts follow its beat. The game is filmed without its music, with its sound effects."
            ))
            .build();
        let choice = |title: &str, sub: &str, first: Option<&gtk::CheckButton>, p: Pick| {
            let r = adw::ActionRow::builder()
                .title(glib::markup_escape_text(title))
                .subtitle(glib::markup_escape_text(sub))
                .subtitle_lines(2)
                .build();
            let c = gtk::CheckButton::new();
            c.set_valign(gtk::Align::Center);
            c.set_group(first);
            r.add_prefix(&c);
            r.set_activatable_widget(Some(&c));
            let pick = pick.clone();
            c.connect_toggled(move |c| {
                if c.is_active() {
                    *pick.borrow_mut() = p.clone();
                }
            });
            (r, c)
        };
        let (row, first) = choice(
            &tr!("Let {name} propose some", name),
            tr!("You choose before anything is filmed"),
            None,
            Pick::Propose,
        );
        first.set_active(true);
        group.add(&row);
        let all = video::musics(&self.ctx.borrow().db, g, true).unwrap_or_default();
        let others = adw::ExpanderRow::builder()
            .title(tr!("Other musics of the library"))
            .build();
        let mut n = 0;
        for m in &all {
            let (row, _) = choice(
                &m.name,
                &about(m),
                Some(&first),
                Pick::Asset(m.asset, m.name.clone()),
            );
            row.add_suffix(&listen_button(m.file.clone(), playing, &self.act.toast));
            if m.in_game {
                group.add(&row);
            } else {
                others.add_row(&row);
                n += 1;
            }
        }
        if n > 0 {
            others.set_subtitle(&n.to_string());
            group.add(&others);
        }
        // A file that is not in the library.
        let (row, check) = choice(
            tr!("A file from the computer"),
            tr!("None chosen"),
            Some(&first),
            Pick::Propose,
        );
        let open = gtk::Button::with_label(tr!("Choose…"));
        open.set_valign(gtk::Align::Center);
        row.add_suffix(&open);
        check.set_sensitive(false);
        let file: Rc<RefCell<Option<PathBuf>>> = Rc::default();
        {
            let (pick, file) = (pick.clone(), file.clone());
            check.connect_toggled(move |c| {
                if let (true, Some(f)) = (c.is_active(), file.borrow().as_ref()) {
                    *pick.borrow_mut() = Pick::File(f.clone());
                }
            });
        }
        {
            let (pick, row) = (pick.clone(), row.clone());
            open.connect_clicked(move |b| {
                let filter = gtk::FileFilter::new();
                filter.set_name(Some(tr!("Music")));
                filter.add_mime_type("audio/*");
                let filters = gio::ListStore::new::<gtk::FileFilter>();
                filters.append(&filter);
                let d = gtk::FileDialog::builder()
                    .title(tr!("Choose a music"))
                    .modal(true)
                    .filters(&filters)
                    .build();
                let win = b.root().and_downcast::<gtk::Window>();
                let (pick, row, check, file) =
                    (pick.clone(), row.clone(), check.clone(), file.clone());
                d.open(win.as_ref(), gio::Cancellable::NONE, move |r| {
                    let Some(f) = r.ok().and_then(|f| f.path()) else {
                        return;
                    };
                    let n = f
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    row.set_subtitle(&glib::markup_escape_text(&n));
                    *file.borrow_mut() = Some(f.clone());
                    check.set_sensitive(true);
                    check.set_active(true);
                    *pick.borrow_mut() = Pick::File(f);
                });
            });
        }
        group.add(&row);
        group.upcast()
    }

    /// The videos already made of a game: watch the newest version, open the folder, throw away.
    fn made_group(self: &Rc<Self>, g: &Game) -> Option<gtk::Widget> {
        let l = video::projects(&self.ctx.borrow().config, g).unwrap_or_default();
        if l.is_empty() {
            return None;
        }
        let group = adw::PreferencesGroup::builder()
            .title(tr!("Videos already made"))
            .build();
        for p in l {
            let last = video::renders(&p).pop();
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&p.title))
                .subtitle(match &last {
                    Some((v, _)) => tr!("version {v}", v),
                    None => tr!("not finished").to_string(),
                })
                .build();
            let icon = |icon: &str, tip: &str| {
                let b = gtk::Button::from_icon_name(icon);
                b.add_css_class("flat");
                b.set_valign(gtk::Align::Center);
                b.set_tooltip_text(Some(tip));
                b.update_property(&[gtk::accessible::Property::Label(tip)]);
                row.add_suffix(&b);
                b
            };
            if let Some((_, f)) = last {
                icon("media-playback-start-symbolic", tr!("Watch"))
                    .connect_clicked(move |b| launch(&f, b));
            }
            let dir = p.dir.clone();
            icon("folder-open-symbolic", tr!("Open the folder"))
                .connect_clicked(move |b| launch(&dir, b));
            let (dir, toast, group2, row2) = (
                p.dir.clone(),
                self.act.toast.clone(),
                group.downgrade(),
                row.downgrade(),
            );
            icon(
                "user-trash-symbolic",
                tr!("Move it to the trash, with everything filmed for it"),
            )
            .connect_clicked(move |_| {
                match gio::File::for_path(&dir).trash(gio::Cancellable::NONE) {
                    Ok(()) => {
                        if let (Some(g), Some(r)) = (group2.upgrade(), row2.upgrade()) {
                            g.remove(&r);
                        }
                        toast(tr!("Moved to the trash"));
                    }
                    Err(e) => toast(&e.to_string()),
                }
            });
            group.add(&row);
        }
        Some(group.upcast())
    }
}

/// Opens a file or a folder with the computer's app for it.
fn launch(p: &std::path::Path, from: &gtk::Button) {
    let win = from.root().and_downcast::<gtk::Window>();
    gtk::FileLauncher::new(Some(&gio::File::for_path(p))).launch(
        win.as_ref(),
        gio::Cancellable::NONE,
        |_| {},
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mission_names_the_music_the_user_chose() {
        let t = mission("Harbor", "16:9", 30, "", &Pick::Asset(12, "Storm".into()));
        assert!(t.contains("Harbor") && t.contains("« Storm » (asset 12)") && t.contains("30"));
        let t = mission("Harbor", "9:16", 15, "the boss", &Pick::Propose);
        assert!(t.contains("9:16") && t.contains("the boss") && t.contains("wait for my choice"));
    }
}
