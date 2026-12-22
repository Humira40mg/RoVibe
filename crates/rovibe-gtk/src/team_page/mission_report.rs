//! The report of a mission (missionreport.rs): what the checks found, what the agent says, the
//! screenshots, every file it changed with its diff, and the user's three answers: accept, send back
//! with a note, or undo the changes.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::config::Environment;
use rovibe_core::missionreport::{self as mr, Changed, MissionReport, Verdict};
use rovibe_core::tr;

use super::TeamPage;
use crate::dialogs::AgentRequest;
use crate::studio_page::run_rovibe;

/// Characters of the agent's last answer shown (the rest is in the report pile).
const ANSWER_CHARS: usize = 2500;

fn section(title: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(title));
    l.add_css_class("rv-title");
    l.add_css_class("title-4");
    l.set_xalign(0.0);
    l.set_margin_top(6);
    l
}

fn wrapped(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_xalign(0.0);
    l.set_selectable(true);
    l
}

/// The banner on top: did the checks pass?
fn banner(r: &MissionReport) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let (class, head, sub) = match r.verdict {
        Verdict::Passed => (
            "rv-card-teal",
            tr!("Checked: everything asked passed").to_string(),
            r.proofs
                .as_ref()
                .filter(|p| !p.checks.is_empty())
                .map(|p| tr!("Checks: {list}", list = p.checks.join(", ")))
                .unwrap_or_default(),
        ),
        Verdict::Failing => (
            "rv-card-mustard",
            if r.proofs.as_ref().is_some_and(|p| p.gave_up) {
                tr!("The agent stopped with checks still failing").to_string()
            } else {
                tr!("Checks failing").to_string()
            },
            tr!("Read the verification below before accepting.").to_string(),
        ),
        Verdict::Unchecked => (
            "rv-card-cream",
            tr!("Not checked").to_string(),
            tr!("No check ran for this mission: look at the changes yourself.").to_string(),
        ),
    };
    b.add_css_class(class);
    let h = gtk::Label::new(Some(&head));
    h.add_css_class("heading");
    h.set_xalign(0.0);
    b.append(&h);
    if !sub.is_empty() {
        let s = wrapped(&sub);
        s.set_selectable(false);
        b.append(&s);
    }
    if r.undone_at.is_some() {
        let u = wrapped(tr!(
            "Undone: the files are back as they were before the mission (the agent's versions are kept)."
        ));
        u.set_selectable(false);
        u.add_css_class("heading");
        b.append(&u);
    }
    b.upcast()
}

fn status_text(c: &Changed) -> &'static str {
    match c.status {
        "created" => tr!("created"),
        "deleted" => tr!("deleted"),
        "unchanged" => tr!("back as before"),
        "too big" => tr!("too big to keep"),
        _ => tr!("changed"),
    }
}

/// A diff, coloured: added lines green, removed lines red.
fn diff_view(diff: &str) -> gtk::Widget {
    let buf = gtk::TextBuffer::new(None);
    let add = buf.create_tag(Some("add"), &[("foreground", &"#b5dc6a")]);
    let del = buf.create_tag(Some("del"), &[("foreground", &"#ff8f78")]);
    let hunk = buf.create_tag(Some("hunk"), &[("foreground", &"#f2b33d")]);
    for line in diff.lines() {
        let tag = if line.starts_with("+++") || line.starts_with("---") {
            None
        } else if line.starts_with('+') {
            add.as_ref()
        } else if line.starts_with('-') {
            del.as_ref()
        } else if line.starts_with("@@") {
            hunk.as_ref()
        } else {
            None
        };
        let mut end = buf.end_iter();
        match tag {
            Some(t) => buf.insert_with_tags(&mut end, &format!("{line}\n"), &[t]),
            None => buf.insert(&mut end, &format!("{line}\n")),
        }
    }
    let v = gtk::TextView::with_buffer(&buf);
    v.set_editable(false);
    v.set_monospace(true);
    v.set_cursor_visible(false);
    v.set_wrap_mode(gtk::WrapMode::None);
    v.add_css_class("rv-diff");
    v.set_left_margin(8);
    v.set_top_margin(6);
    v.set_bottom_margin(6);
    gtk::ScrolledWindow::builder()
        .child(&v)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .build()
        .upcast()
}

impl TeamPage {
    /// The report of `mission`, with the buttons to accept, send back or undo.
    pub(super) fn mission_report_dialog(
        self: &Rc<Self>,
        env: &Environment,
        slug: &str,
        mission: &str,
        game: Option<String>,
    ) {
        let r = {
            let c = self.ctx.borrow();
            mr::report(env, &c.paths, Some(&c.db), slug, mission)
        };
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                (self.act.toast)(&format!("{e:#}"));
                return;
            }
        };
        let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
        body.append(&banner(&r));

        // What the agent says.
        if let Some(a) = r.last_answer.as_ref().or(r.relay.as_ref()) {
            body.append(&section(tr!("What the agent says")));
            let mut t: String = a.chars().take(ANSWER_CHARS).collect();
            if a.chars().count() > ANSWER_CHARS {
                t.push_str(" …");
            }
            let l = wrapped(&t);
            let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
            card.add_css_class("rv-card-cream");
            card.append(&l);
            body.append(&card);
        }

        // Screenshots.
        if !r.images.is_empty() {
            body.append(&section(tr!("Screenshots")));
            let flow = gtk::FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_max_children_per_line(3);
            flow.set_column_spacing(8);
            flow.set_row_spacing(8);
            for p in &r.images {
                // A small texture, so the picture's natural size is the thumbnail's.
                let pic = match crate::assets_page::load_texture(p, 232, 131) {
                    Some(t) => gtk::Picture::for_paintable(&t),
                    None => gtk::Picture::for_filename(p),
                };
                pic.set_content_fit(gtk::ContentFit::Contain);
                pic.set_size_request(232, 131);
                let b = gtk::Button::new();
                b.set_child(Some(&pic));
                b.add_css_class("flat");
                b.set_tooltip_text(Some(tr!("Open the image")));
                let (path, me) = (p.clone(), self.clone());
                b.connect_clicked(move |w| {
                    let win = w.root().and_downcast::<gtk::Window>();
                    let me = me.clone();
                    gtk::FileLauncher::new(Some(&gio::File::for_path(&path))).launch(
                        win.as_ref(),
                        gio::Cancellable::NONE,
                        move |res| {
                            if let Err(e) = res {
                                (me.act.toast)(&e.to_string());
                            }
                        },
                    );
                });
                flow.append(&b);
            }
            body.append(&flow);
        }

        // Files.
        body.append(&section(tr!("Files changed")));
        let files = adw::PreferencesGroup::new();
        if r.files.is_empty() {
            files.add(
                &adw::ActionRow::builder()
                    .title(tr!(
                        "None seen: RoVibe keeps the files the agent edits in the game's code folder."
                    ))
                    .build(),
            );
        }
        for (n, c) in r.files.iter().enumerate() {
            let sub = if c.added + c.removed > 0 {
                format!("{} · +{} −{}", status_text(c), c.added, c.removed)
            } else {
                status_text(c).to_string()
            };
            let row = adw::ExpanderRow::builder()
                .title(glib::markup_escape_text(&c.rel).as_str())
                .subtitle(glib::markup_escape_text(&sub).as_str())
                .build();
            if !c.diff.is_empty() {
                let holder = gtk::ListBoxRow::new();
                holder.set_activatable(false);
                holder.set_child(Some(&diff_view(&c.diff)));
                row.add_row(&holder);
                // The first diff is open: most missions change one or two files.
                row.set_expanded(n == 0 && r.files.len() <= 3);
            }
            files.add(&row);
        }
        body.append(&files);

        // The checks' own words.
        if let Some(v) = &r.verification {
            let x = adw::ExpanderRow::builder()
                .title(tr!("Verification details"))
                .build();
            let holder = gtk::ListBoxRow::new();
            holder.set_activatable(false);
            let l = wrapped(v.trim());
            l.set_margin_start(12);
            l.set_margin_end(12);
            l.set_margin_top(8);
            l.set_margin_bottom(8);
            holder.set_child(Some(&l));
            x.add_row(&holder);
            let g = adw::PreferencesGroup::new();
            g.add(&x);
            body.append(&g);
        }

        // The answers.
        let note_view = gtk::TextView::new();
        note_view.set_wrap_mode(gtk::WrapMode::WordChar);
        note_view.set_top_margin(8);
        note_view.set_left_margin(8);
        note_view.set_size_request(-1, 70);
        let note_frame = gtk::Frame::new(None);
        note_frame.set_child(Some(&crate::dictate::frame(&note_view, &note_view)));
        let note_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        note_box.append(&wrapped(tr!(
            "What should they redo? Your note is added to the mission, and a fresh session goes on with it."
        )));
        note_box.append(&note_frame);
        let send = gtk::Button::with_label(tr!("Send back"));
        send.add_css_class("pill");
        send.add_css_class("suggested-action");
        send.set_halign(gtk::Align::End);
        note_box.append(&send);
        let reveal = gtk::Revealer::new();
        reveal.set_child(Some(&note_box));

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        buttons.set_margin_top(6);
        let accept = gtk::Button::with_label(tr!("Accept"));
        accept.add_css_class("pill");
        accept.add_css_class("suggested-action");
        accept.set_sensitive(r.mission.state != "done");
        let redo = gtk::Button::with_label(tr!("Send back…"));
        redo.add_css_class("pill");
        let undo = gtk::Button::with_label(tr!("Undo the changes…"));
        undo.add_css_class("pill");
        undo.add_css_class("destructive-action");
        undo.set_sensitive(
            r.undone_at.is_none()
                && r.files
                    .iter()
                    .any(|c| c.status != "unchanged" && c.status != "too big"),
        );
        buttons.append(&accept);
        buttons.append(&redo);
        buttons.append(&undo);
        // The answers stay in view under the report.
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 6);
        bottom.set_margin_start(16);
        bottom.set_margin_end(16);
        bottom.set_margin_bottom(12);
        bottom.append(&reveal);
        bottom.append(&buttons);

        let dialog = adw::Dialog::builder()
            .title(tr!("Report: {t}", t = r.mission.title))
            .content_width(760)
            .content_height(640)
            .build();
        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        // What the agent says, read aloud.
        if let Some(a) = r.last_answer.as_ref().or(r.relay.as_ref()) {
            let toast = self.act.toast.clone();
            header.pack_start(&crate::speak::button(
                &self.ctx,
                a,
                Rc::new(move |m: &str| toast(m)),
            ));
            dialog.connect_closed(|_| crate::speak::stop());
        }
        view.add_top_bar(&header);
        view.add_bottom_bar(&bottom);
        view.set_content(Some(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(
                    &adw::Clamp::builder()
                        .maximum_size(740)
                        .child(&body)
                        .margin_top(12)
                        .margin_bottom(18)
                        .margin_start(12)
                        .margin_end(12)
                        .build(),
                )
                .build(),
        ));
        dialog.set_child(Some(&view));

        let base = |extra: &[&str]| -> Vec<String> {
            let mut v: Vec<String> = vec!["team".into()];
            v.extend(extra.iter().map(|s| s.to_string()));
            v.extend(["--env".to_string(), env.name.clone()]);
            v
        };
        {
            let (me, d) = (self.clone(), dialog.clone());
            let args = base(&["missions", slug, "--set", &format!("{mission}=done")]);
            accept.connect_clicked(move |_| {
                d.close();
                let me = me.clone();
                run_rovibe(args.clone(), move |r| match r {
                    Ok(_) => {
                        (me.act.toast)(tr!("Mission accepted."));
                        me.reload(true);
                    }
                    Err(e) => (me.act.toast)(&e),
                });
            });
        }
        {
            let (reveal, nv) = (reveal.clone(), note_view.clone());
            redo.connect_clicked(move |_| {
                reveal.set_reveal_child(!reveal.reveals_child());
                nv.grab_focus();
            });
        }
        {
            let (me, d, nv) = (self.clone(), dialog.clone(), note_view.clone());
            let (slug, mission) = (slug.to_string(), mission.to_string());
            let env_name = env.name.clone();
            send.connect_clicked(move |_| {
                let b = nv.buffer();
                let note = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
                if note.trim().is_empty() {
                    (me.act.toast)(tr!("Say what to redo."));
                    return;
                }
                d.close();
                let me = me.clone();
                let (slug, mission, game) = (slug.clone(), mission.clone(), game.clone());
                let args = vec![
                    "team".into(),
                    "report".into(),
                    slug.clone(),
                    mission.clone(),
                    "--send-back".into(),
                    note,
                    "--env".into(),
                    env_name.clone(),
                ];
                run_rovibe(args, move |r| match r {
                    Ok(_) => match game {
                        Some(g) => me.start(AgentRequest {
                            game: g,
                            task: String::new(),
                            name: None,
                            model: None,
                            permission_mode: None,
                            employee: Some(slug.clone()),
                            mission: Some(mission.clone()),
                            chat: false,
                            open: false,
                            checks: vec![],
                        }),
                        None => {
                            (me.act.toast)(tr!("Sent back: continue the mission to start on it."));
                            me.reload(true);
                        }
                    },
                    Err(e) => (me.act.toast)(&e),
                });
            });
        }
        {
            let (me, d) = (self.clone(), dialog.clone());
            let args = base(&["report", slug, mission, "--undo"]);
            let n = r
                .files
                .iter()
                .filter(|c| c.status != "unchanged" && c.status != "too big")
                .count();
            undo.connect_clicked(move |_| {
                let a = adw::AlertDialog::builder()
                    .heading(tr!("Undo the changes?"))
                    .body(tr!(
                        "{n} file(s) go back to how they were before the mission; files it created are removed. \
                         The agent's versions are kept in RoVibe's state folder. Changes made outside RoVibe's \
                         edit tools (in Studio, by a script) are not undone.",
                        n
                    ))
                    .build();
                a.add_responses(&[("cancel", tr!("Cancel")), ("undo", tr!("Undo"))]);
                a.set_response_appearance("undo", adw::ResponseAppearance::Destructive);
                a.set_default_response(Some("cancel"));
                let (me2, d, args) = (me.clone(), d.clone(), args.clone());
                a.connect_response(None, move |_, resp| {
                    if resp != "undo" {
                        return;
                    }
                    d.close();
                    let me = me2.clone();
                    run_rovibe(args.clone(), move |r| match r {
                        Ok(_) => {
                            (me.act.toast)(tr!("The files are back as before the mission."));
                            me.reload(true);
                        }
                        Err(e) => (me.act.toast)(&e),
                    });
                });
                a.present(Some(&me.root));
            });
        }
        dialog.present(Some(&self.root));
        // Not a selectable text: it would open with everything selected.
        if accept.is_sensitive() {
            dialog.set_focus(Some(&accept));
        } else {
            dialog.set_focus(Some(&redo));
        }
    }
}
