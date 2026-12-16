//! "Team" page: the employees (team.rs), what each one is doing, their open missions and their
//! reports, and the buttons to hire, talk to someone, give a mission or let someone go.
//!
//! A plain list for now: the 2D office (one office per employee, the break room, the project lead
//! walking the corridor) comes on top of the same data later.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use rovibe_core::agents::Agent;
use rovibe_core::config::Environment;
use rovibe_core::games;
use rovibe_core::team::{self, Employee, Mission};

use crate::dialogs::{AgentRequest, Shared, StartDone};
use crate::studio_page::run_rovibe;

/// Reports listed under an employee.
const REPORTS_SHOWN: usize = 5;

/// What the page asks the window to do.
pub struct TeamActions {
    pub toast: Rc<dyn Fn(&str)>,
    pub start: Rc<dyn Fn(AgentRequest, StartDone)>,
    pub open_agent: Rc<dyn Fn(i64)>,
}

pub struct TeamPage {
    pub root: gtk::Widget,
    ctx: Shared,
    act: TeamActions,
    content: gtk::Box,
    /// What the last build showed, to rebuild only on a change.
    shown: RefCell<String>,
    /// Employees whose row is open.
    expanded: RefCell<Vec<String>>,
    /// Employees already shown once (a row opens by itself the first time when there is something new).
    known: RefCell<Vec<String>>,
    timer: Cell<bool>,
}

/// How an agent CLI is called in the window.
fn cli_name(cli: &str) -> String {
    match cli {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "agy" => "Antigravity".into(),
        other => other.to_string(),
    }
}

fn text_of(v: &gtk::TextView) -> String {
    let b = v.buffer();
    b.text(&b.start_iter(), &b.end_iter(), false)
        .trim()
        .to_string()
}

fn text_box(min_height: i32) -> (gtk::TextView, gtk::Frame) {
    let v = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .accepts_tab(false)
        .build();
    let f = gtk::Frame::builder()
        .child(
            &gtk::ScrolledWindow::builder()
                .child(&v)
                .min_content_height(min_height)
                .build(),
        )
        .build();
    (v, f)
}

fn error_label() -> gtk::Label {
    let l = gtk::Label::new(None);
    l.add_css_class("error");
    l.set_wrap(true);
    l.set_visible(false);
    l
}

/// An in-window dialog with a header bar and one main button.
fn frame(title: &str, body: &gtk::Widget, action_label: &str) -> (adw::Dialog, gtk::Button) {
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(540)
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
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&clamp)
            .build(),
    ));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&ok));
    (dialog, ok)
}

/// The session an employee is in, if any (the newest one still running).
fn live_session<'a>(agents: &'a [Agent], slug: &str) -> Option<&'a Agent> {
    agents
        .iter()
        .filter(|a| a.employee.as_deref() == Some(slug) && a.is_active())
        .max_by_key(|a| a.id)
}

impl TeamPage {
    pub fn new(ctx: Shared, act: TeamActions) -> Rc<TeamPage> {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.set_margin_top(18);
        content.set_margin_bottom(24);
        content.set_margin_start(12);
        content.set_margin_end(12);
        let clamp = adw::Clamp::builder()
            .maximum_size(860)
            .child(&content)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        let page = Rc::new(TeamPage {
            root: scroll.upcast(),
            ctx,
            act,
            content,
            shown: RefCell::default(),
            expanded: RefCell::default(),
            known: RefCell::default(),
            timer: Cell::new(false),
        });
        let weak = Rc::downgrade(&page);
        page.root.connect_map(move |_| {
            if let Some(p) = weak.upgrade() {
                p.reload(true);
                p.watch();
            }
        });
        page
    }

    /// While the page is shown, follow the sessions and the team's files.
    fn watch(self: &Rc<Self>) {
        if self.timer.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(4, move || {
            let Some(p) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !p.root.is_mapped() {
                p.timer.set(false);
                return glib::ControlFlow::Break;
            }
            p.reload(false);
            glib::ControlFlow::Continue
        });
    }

    fn env(&self) -> Option<Environment> {
        self.ctx.borrow().config.default_environment().cloned()
    }

    /// Rebuilds the page (with `force`, even when nothing changed).
    pub fn reload(self: &Rc<Self>, force: bool) {
        let env = self.env();
        let (people, agents, games): (Vec<Employee>, Vec<Agent>, Vec<games::Game>) = {
            let c = self.ctx.borrow();
            (
                env.as_ref()
                    .and_then(|e| team::list(e, false).ok())
                    .unwrap_or_default(),
                rovibe_core::agents::list(&c.db, false, None).unwrap_or_default(),
                games::list(&c.db, env.as_ref().map(|e| e.name.as_str())).unwrap_or_default(),
            )
        };
        let missions: Vec<Vec<Mission>> = people
            .iter()
            .map(|e| {
                env.as_ref()
                    .and_then(|env| team::missions(env, &e.profile.slug).ok())
                    .unwrap_or_default()
            })
            .collect();
        let reports: Vec<Vec<team::ReportRef>> = people
            .iter()
            .map(|e| {
                env.as_ref()
                    .and_then(|env| team::reports(env, &e.profile.slug).ok())
                    .unwrap_or_default()
            })
            .collect();
        let sig = format!(
            "{:?}|{:?}|{:?}|{:?}|{:?}",
            env.as_ref().map(|e| &e.name),
            people,
            missions,
            reports,
            agents
                .iter()
                .filter(|a| a.employee.is_some())
                .map(|a| (a.id, &a.state, &a.mission, &a.waiting_for))
                .collect::<Vec<_>>()
        );
        if !force && *self.shown.borrow() == sig {
            return;
        }
        *self.shown.borrow_mut() = sig;
        while let Some(c) = self.content.first_child() {
            self.content.remove(&c);
        }
        let Some(env) = env else {
            self.content.append(
                &adw::StatusPage::builder()
                    .icon_name("system-users-symbolic")
                    .title(tr!("No team yet"))
                    .description(tr!("Add a game first: the team works in its environment."))
                    .vexpand(true)
                    .build(),
            );
            return;
        };
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let title = gtk::Label::new(Some(tr!("Your team")));
        title.add_css_class("title-2");
        title.set_xalign(0.0);
        title.set_hexpand(true);
        head.append(&title);
        let hire = gtk::Button::with_label(tr!("Recruit…"));
        hire.add_css_class("suggested-action");
        let me = self.clone();
        hire.connect_clicked(move |_| me.hire_dialog());
        head.append(&hire);
        self.content.append(&head);

        if people.is_empty() {
            let b = gtk::Button::with_label(tr!("Recruit your first employee…"));
            b.add_css_class("pill");
            b.add_css_class("suggested-action");
            b.set_halign(gtk::Align::Center);
            let me = self.clone();
            b.connect_clicked(move |_| me.hire_dialog());
            self.content.append(
                &adw::StatusPage::builder()
                    .icon_name("system-users-symbolic")
                    .title(tr!("Nobody on the team yet"))
                    .description(tr!(
                        "An employee keeps their memory and their playbook from one mission to the next, \
                         learns how you like things done and reports to you. Each mission is a fresh session."
                    ))
                    .child(&b)
                    .vexpand(true)
                    .build(),
            );
            return;
        }

        let group = adw::PreferencesGroup::new();
        for ((e, ms), rs) in people.iter().zip(&missions).zip(&reports) {
            group.add(&self.employee_row(&env, e, ms, rs, &agents, &games));
        }
        self.content.append(&group);
    }

    fn employee_row(
        self: &Rc<Self>,
        env: &Environment,
        e: &Employee,
        missions: &[Mission],
        reports: &[team::ReportRef],
        agents: &[Agent],
        games: &[games::Game],
    ) -> adw::ExpanderRow {
        let p = &e.profile;
        let live = live_session(agents, &p.slug);
        let doing = match live {
            Some(a) => {
                let what = a
                    .mission
                    .as_ref()
                    .and_then(|id| missions.iter().find(|m| &m.id == id))
                    .map(|m| m.title.clone())
                    .or_else(|| a.task.as_deref().and_then(rovibe_core::agents::summary));
                match (a.state.as_str(), what) {
                    ("waiting", _) => tr!("waiting for you").to_string(),
                    (_, Some(w)) => tr!("working: {w}", w),
                    _ => tr!("in a session").to_string(),
                }
            }
            None => tr!("free (break room)").to_string(),
        };
        let mut sub = vec![
            cli_name(&p.cli),
            p.specialty
                .clone()
                .unwrap_or_else(|| tr!("does everything").to_string()),
            doing,
        ];
        if e.unread_reports > 0 {
            sub.push(tr!("{n} unread report(s)", n = e.unread_reports));
        }
        if e.proposed > 0 {
            sub.push(tr!("{n} lesson(s) waiting for your yes", n = e.proposed));
        }
        let row = adw::ExpanderRow::builder()
            .title(glib::markup_escape_text(&p.name).as_str())
            .subtitle(glib::markup_escape_text(&sub.join(" · ")).as_str())
            .build();
        if !self.known.borrow().contains(&p.slug) {
            self.known.borrow_mut().push(p.slug.clone());
            if e.unread_reports > 0 || missions.iter().any(|m| m.state == "open") {
                self.expanded.borrow_mut().push(p.slug.clone());
            }
        }
        row.set_expanded(self.expanded.borrow().contains(&p.slug));
        let me = self.clone();
        let slug = p.slug.clone();
        row.connect_expanded_notify(move |r| {
            let mut x = me.expanded.borrow_mut();
            x.retain(|s| s != &slug);
            if r.is_expanded() {
                x.push(slug.clone());
            }
        });
        let their_games: Vec<games::Game> = games
            .iter()
            .filter(|g| p.games.is_empty() || p.games.contains(&g.slug))
            .cloned()
            .collect();

        // Talk: their session, or a new one that waits for you.
        let talk = gtk::Button::with_label(tr!("Talk"));
        talk.set_valign(gtk::Align::Center);
        talk.set_tooltip_text(Some(tr!(
            "Open their session, or start one that waits for what you say"
        )));
        {
            let me = self.clone();
            let live = live.map(|a| a.id);
            let (slug, gs) = (p.slug.clone(), their_games.clone());
            talk.connect_clicked(move |_| match live {
                Some(id) => (me.act.open_agent)(id),
                None if gs.len() == 1 => me.start(AgentRequest {
                    game: gs[0].slug.clone(),
                    task: String::new(),
                    name: None,
                    model: None,
                    permission_mode: None,
                    employee: Some(slug.clone()),
                    mission: None,
                }),
                None => me.mission_dialog(&slug, &gs, true),
            });
        }
        let give = gtk::Button::with_label(tr!("Mission…"));
        give.set_valign(gtk::Align::Center);
        give.set_tooltip_text(Some(tr!(
            "Give a mission: a fresh session that works on it and reports to you"
        )));
        {
            let me = self.clone();
            let (slug, gs) = (p.slug.clone(), their_games.clone());
            give.connect_clicked(move |_| me.mission_dialog(&slug, &gs, false));
        }
        row.add_suffix(&give);
        row.add_suffix(&talk);

        // Open missions.
        for m in missions.iter().filter(|m| m.state == "open") {
            let mut s = vec![];
            if let Some(g) = &m.game {
                s.push(g.clone());
            }
            if let Some(d) = &m.created {
                s.push(tr!("since {d}", d));
            }
            if m.has_relay {
                s.push(tr!("handover note ready").to_string());
            }
            let r = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&tr!("Mission: {t}", t = m.title)).as_str())
                .subtitle(glib::markup_escape_text(&s.join(" · ")).as_str())
                .build();
            let on_it = agents.iter().find(|a| {
                a.is_active()
                    && a.employee.as_deref() == Some(&p.slug)
                    && a.mission.as_deref() == Some(&m.id)
            });
            let go = gtk::Button::with_label(if on_it.is_some() {
                tr!("Open")
            } else {
                tr!("Continue")
            });
            go.set_valign(gtk::Align::Center);
            go.set_tooltip_text(Some(tr!(
                "A fresh session goes on with it from its handover note"
            )));
            {
                let me = self.clone();
                let on_it = on_it.map(|a| a.id);
                let slug = p.slug.clone();
                let id = m.id.clone();
                let game = m
                    .game
                    .clone()
                    .or_else(|| their_games.first().map(|g| g.slug.clone()));
                go.connect_clicked(move |_| match (on_it, &game) {
                    (Some(a), _) => (me.act.open_agent)(a),
                    (None, Some(g)) => me.start(AgentRequest {
                        game: g.clone(),
                        task: String::new(),
                        name: None,
                        model: None,
                        permission_mode: None,
                        employee: Some(slug.clone()),
                        mission: Some(id.clone()),
                    }),
                    (None, None) => (me.act.toast)(tr!("Add a game first.")),
                });
            }
            r.add_suffix(&go);
            let done = gtk::Button::from_icon_name("object-select-symbolic");
            done.set_valign(gtk::Align::Center);
            done.add_css_class("flat");
            done.set_tooltip_text(Some(tr!("Mark it done")));
            {
                let me = self.clone();
                let args = vec![
                    "team".into(),
                    "missions".into(),
                    p.slug.clone(),
                    "--set".into(),
                    format!("{}=done", m.id),
                    "--env".into(),
                    env.name.clone(),
                ];
                done.connect_clicked(move |_| {
                    let me = me.clone();
                    run_rovibe(args.clone(), move |r| match r {
                        Ok(_) => me.reload(true),
                        Err(e) => (me.act.toast)(&e),
                    });
                });
            }
            r.add_suffix(&done);
            row.add_row(&r);
        }

        // The pile of reports.
        for rp in reports.iter().take(REPORTS_SHOWN) {
            let s: Vec<String> = [rp.date.clone(), rp.game.clone()]
                .into_iter()
                .flatten()
                .collect();
            let title = if rp.read {
                glib::markup_escape_text(&rp.title).to_string()
            } else {
                format!("<b>{}</b>", glib::markup_escape_text(&rp.title))
            };
            let r = adw::ActionRow::builder()
                .title(tr!("Report: {t}", t = title))
                .subtitle(glib::markup_escape_text(&s.join(" · ")).as_str())
                .activatable(true)
                .build();
            r.add_prefix(&gtk::Image::from_icon_name(if rp.read {
                "mail-read-symbolic"
            } else {
                "mail-unread-symbolic"
            }));
            let me = self.clone();
            let (slug, file, env) = (p.slug.clone(), rp.file.clone(), env.clone());
            let dir = e.dir.clone();
            r.connect_activated(move |_| me.read_report(&env, &slug, &dir, &file));
            row.add_row(&r);
        }

        // Leaving.
        let leave = adw::ActionRow::builder()
            .title(tr!("Their folder"))
            .subtitle(rovibe_core::util::display_path(&e.dir))
            .build();
        let open = gtk::Button::from_icon_name("folder-open-symbolic");
        open.set_valign(gtk::Align::Center);
        open.add_css_class("flat");
        open.set_tooltip_text(Some(tr!(
            "Profile, playbook, memory, reports and missions: plain files you can edit"
        )));
        let dir = e.dir.clone();
        let me = self.clone();
        open.connect_clicked(move |_| {
            let f = gtk::gio::File::for_path(&dir);
            if let Err(err) = gtk::gio::AppInfo::launch_default_for_uri(
                &f.uri(),
                gtk::gio::AppLaunchContext::NONE,
            ) {
                (me.act.toast)(&err.to_string());
            }
        });
        leave.add_suffix(&open);
        let fire = gtk::Button::with_label(tr!("Let go…"));
        fire.set_valign(gtk::Align::Center);
        fire.add_css_class("destructive-action");
        {
            let me = self.clone();
            let (slug, name, env) = (p.slug.clone(), p.name.clone(), env.name.clone());
            let busy = live.is_some();
            fire.connect_clicked(move |_| {
                if busy {
                    (me.act.toast)(&tr!(
                        "{name} is in a session: stop it first.",
                        name = name.as_str()
                    ));
                    return;
                }
                me.fire_dialog(&slug, &name, &env);
            });
        }
        leave.add_suffix(&fire);
        row.add_row(&leave);
        row
    }

    fn start(self: &Rc<Self>, req: AgentRequest) {
        let me = self.clone();
        (self.act.start)(req, Rc::new(move |_| me.reload(true)));
    }

    fn read_report(
        self: &Rc<Self>,
        env: &Environment,
        slug: &str,
        dir: &std::path::Path,
        file: &str,
    ) {
        let text = match std::fs::read_to_string(dir.join("rapports").join(file)) {
            Ok(t) => t,
            Err(e) => return (self.act.toast)(&e.to_string()),
        };
        let body = rovibe_core::memory::split_note(&text).1;
        let label = gtk::Label::new(None);
        label.set_markup(&crate::memory_page::md_to_pango(body.trim()));
        label.set_wrap(true);
        label.set_xalign(0.0);
        label.set_selectable(true);
        let dialog = adw::Dialog::builder()
            .title(tr!("Report"))
            .content_width(640)
            .content_height(560)
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        let clamp = adw::Clamp::builder()
            .child(&label)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        view.set_content(Some(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&clamp)
                .build(),
        ));
        dialog.set_child(Some(&view));
        dialog.present(Some(&self.root));
        if let Err(e) = team::mark_report_read(env, slug, file, true) {
            (self.act.toast)(&format!("{e:#}"));
        }
        self.reload(false);
    }

    fn hire_dialog(self: &Rc<Self>) {
        let Some(env) = self.env() else { return };
        let clis = self.ctx.borrow().config.agents.cli_names();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let who = adw::PreferencesGroup::builder()
            .description(tr!(
                "They stay: their profile, playbook, memory and reports are files in the team folder, and \
                 each mission is a fresh session that starts from them."
            ))
            .build();
        let name = adw::EntryRow::builder().title(tr!("Name")).build();
        who.add(&name);
        let labels: Vec<String> = clis.iter().map(|c| cli_name(c)).collect();
        let cli_model =
            gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
        let cli_row = adw::ComboRow::builder()
            .title(tr!("Works with"))
            .subtitle(tr!("The agent CLI their sessions run"))
            .model(&cli_model)
            .build();
        who.add(&cli_row);
        let specialty = adw::EntryRow::builder()
            .title(tr!("Specialty (empty: does everything)"))
            .build();
        who.add(&specialty);
        let traits = adw::EntryRow::builder()
            .title(tr!("Character (comma-separated, optional)"))
            .build();
        who.add(&traits);
        let expect_group = adw::PreferencesGroup::builder()
            .title(tr!("What you expect from them"))
            .description(tr!(
                "In your words. They read it at every session, and never change it themselves."
            ))
            .build();
        let (expect, expect_frame) = text_box(90);
        expect_group.add(&expect_frame);
        let how = adw::PreferencesGroup::new();
        let learning = adw::SwitchRow::builder()
            .title(tr!("Learns on their own"))
            .subtitle(tr!(
                "On: what you correct goes into their playbook at once. Off: they propose, you say yes."
            ))
            .active(true)
            .build();
        how.add(&learning);
        let model = adw::EntryRow::builder()
            .title(tr!("Model (optional)"))
            .build();
        how.add(&model);
        let err = error_label();
        body.append(&who);
        body.append(&expect_group);
        body.append(&how);
        body.append(&err);
        let (dialog, ok) = frame(tr!("Recruit"), body.upcast_ref(), tr!("Recruit"));
        let me = self.clone();
        let d = dialog.clone();
        let name2 = name.clone();
        ok.connect_clicked(move |b| {
            let n = name2.text().trim().to_string();
            let x = text_of(&expect);
            if n.is_empty() {
                err.set_text(tr!("Give them a name."));
                err.set_visible(true);
                return;
            }
            if x.is_empty() {
                err.set_text(tr!(
                    "Say in a sentence what you expect from them: it guides every session."
                ));
                err.set_visible(true);
                return;
            }
            let mut args = vec![
                "team".to_string(),
                "hire".into(),
                n.clone(),
                "--expect".into(),
                x,
                "--cli".into(),
                clis[cli_row.selected() as usize].clone(),
                "--learning".into(),
                if learning.is_active() { "auto" } else { "ask" }.into(),
                "--env".into(),
                env.name.clone(),
            ];
            let s = specialty.text().trim().to_string();
            if !s.is_empty() {
                args.extend(["--specialty".into(), s]);
            }
            let m = model.text().trim().to_string();
            if !m.is_empty() {
                args.extend(["--model".into(), m]);
            }
            for t in traits
                .text()
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                args.extend(["--trait".into(), t.to_string()]);
            }
            b.set_sensitive(false);
            err.set_visible(false);
            let (me, d, err, b) = (me.clone(), d.clone(), err.clone(), b.clone());
            run_rovibe(args, move |r| match r {
                Ok(_) => {
                    d.close();
                    (me.act.toast)(&tr!("{n} joined the team", n = n.as_str()));
                    me.reload(true);
                }
                Err(e) => {
                    err.set_text(&e);
                    err.set_visible(true);
                    b.set_sensitive(true);
                }
            });
        });
        dialog.present(Some(&self.root));
        name.grab_focus();
    }

    /// A mission (or, with `talk`, a session that waits for you) on one of their games.
    fn mission_dialog(self: &Rc<Self>, slug: &str, their_games: &[games::Game], talk: bool) {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let group = adw::PreferencesGroup::new();
        let names: Vec<&str> = their_games.iter().map(|g| g.name.as_str()).collect();
        let game_row = adw::ComboRow::builder()
            .title(tr!("Game"))
            .model(&gtk::StringList::new(&names))
            .build();
        group.add(&game_row);
        body.append(&group);
        let (task, task_frame, done_when) = if talk {
            (None, None, None)
        } else {
            let g = adw::PreferencesGroup::builder()
                .title(tr!("The mission"))
                .build();
            let (v, f) = text_box(110);
            g.add(&f);
            body.append(&g);
            let more = adw::PreferencesGroup::new();
            let dw = adw::EntryRow::builder()
                .title(tr!("Done when (optional)"))
                .build();
            more.add(&dw);
            body.append(&more);
            (Some(v), Some(f), Some(dw))
        };
        let _ = task_frame;
        let err = error_label();
        body.append(&err);
        let (dialog, ok) = frame(
            if talk {
                tr!("Talk")
            } else {
                tr!("New mission")
            },
            body.upcast_ref(),
            tr!("Start"),
        );
        if their_games.is_empty() {
            err.set_text(tr!("Add a game first."));
            err.set_visible(true);
            ok.set_sensitive(false);
        }
        let slugs: Vec<String> = their_games.iter().map(|g| g.slug.clone()).collect();
        let me = self.clone();
        let d = dialog.clone();
        let employee = slug.to_string();
        let task2 = task.clone();
        ok.connect_clicked(move |b| {
            let mut text = task2.as_ref().map(text_of).unwrap_or_default();
            if task2.is_some() && text.is_empty() {
                err.set_text(tr!("Describe the mission."));
                err.set_visible(true);
                return;
            }
            if let Some(w) = done_when
                .as_ref()
                .map(|e| e.text().trim().to_string())
                .filter(|w| !w.is_empty())
            {
                text.push_str(&format!("\n\n{}", tr!("Done when: {w}", w)));
            }
            let req = AgentRequest {
                game: slugs[game_row.selected() as usize].clone(),
                task: text,
                name: None,
                model: None,
                permission_mode: None,
                employee: Some(employee.clone()),
                mission: None,
            };
            b.set_sensitive(false);
            let (me, d, err, b) = (me.clone(), d.clone(), err.clone(), b.clone());
            (me.act.start.clone())(
                req,
                Rc::new(move |r| match r {
                    Ok(()) => {
                        d.close();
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
        if let Some(t) = &task {
            t.grab_focus();
        }
    }

    fn fire_dialog(self: &Rc<Self>, slug: &str, name: &str, env: &str) {
        let d = adw::AlertDialog::builder()
            .heading(tr!("Let {name} go?", name))
            .body(tr!(
                "Their folder moves to the former employees (_equipe/.anciens): nothing is deleted, and you can \
                 hire them again with everything they learned."
            ))
            .build();
        d.add_responses(&[("cancel", tr!("Cancel")), ("fire", tr!("Let go"))]);
        d.set_response_appearance("fire", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        let me = self.clone();
        let args = vec![
            "team".to_string(),
            "fire".into(),
            slug.to_string(),
            "--env".into(),
            env.to_string(),
        ];
        d.connect_response(None, move |_, r| {
            if r != "fire" {
                return;
            }
            let me = me.clone();
            run_rovibe(args.clone(), move |r| match r {
                Ok(_) => me.reload(true),
                Err(e) => (me.act.toast)(&e),
            });
        });
        d.present(Some(&self.root));
    }
}
