//! "Team" page: the employees (team.rs) in their office (office.rs), or as a compact list: what each
//! one is doing, their open missions and their reports, and the buttons to hire, talk to someone,
//! give a mission or let someone go.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use rovibe_core::agents::Agent;
use rovibe_core::config::Environment;
use rovibe_core::games;
use rovibe_core::team::{self, Employee, Mission};
use rovibe_core::usage;

use crate::dialogs::{AgentRequest, Shared, StartDone};
use crate::office::{Doing, Hit, Office, Person, Reserve, Talk};
use crate::studio_page::run_rovibe;

mod mission_report;
mod video_dialog;

/// Reports listed under an employee.
const REPORTS_SHOWN: usize = 5;
/// Finished missions listed with the open ones (their reports stay a click away).
const FINISHED_SHOWN: usize = 5;

/// What the page asks the window to do.
pub struct TeamActions {
    pub toast: Rc<dyn Fn(&str)>,
    pub start: Rc<dyn Fn(AgentRequest, StartDone)>,
    pub open_agent: Rc<dyn Fn(i64)>,
    /// The reserve's shelf: the Assets page.
    pub open_assets: Rc<dyn Fn()>,
    /// An answer was looked at: the sidebar no longer says that they finished.
    pub seen: Rc<dyn Fn()>,
}

/// What the page read last, for the office's clicks.
#[derive(Default)]
struct Snapshot {
    env: Option<Environment>,
    people: Vec<Employee>,
    missions: Vec<Vec<Mission>>,
    reports: Vec<Vec<team::ReportRef>>,
    agents: Vec<Agent>,
    games: Vec<games::Game>,
}

impl Snapshot {
    fn index(&self, slug: &str) -> Option<usize> {
        self.people.iter().position(|e| e.profile.slug == slug)
    }

    fn their_games(&self, i: usize) -> Vec<games::Game> {
        let p = &self.people[i].profile;
        self.games
            .iter()
            .filter(|g| p.games.is_empty() || p.games.contains(&g.slug))
            .cloned()
            .collect()
    }
}

pub struct TeamPage {
    pub root: gtk::Widget,
    ctx: Shared,
    act: TeamActions,
    office: Rc<Office>,
    /// Under the office: who waits for you, what you have not read.
    inbox: adw::PreferencesGroup,
    inbox_rows: RefCell<Vec<gtk::Widget>>,
    content: gtk::Box,
    /// Office, list, or the employees' screens (their CLIs, live).
    views: gtk::Stack,
    as_office: gtk::ToggleButton,
    as_screens: gtk::ToggleButton,
    subtitle: gtk::Label,
    /// Shown when the team cannot be read (its disk is not mounted), instead of an empty team.
    banner: adw::Banner,
    /// The game whose team is shown (the one selected in the sidebar).
    game: RefCell<Option<String>>,
    on_view: RefCell<Option<Rc<dyn Fn()>>>,
    data: RefCell<Snapshot>,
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

/// A guided mission: what the dialog fills in when the person picks this kind.
struct MissionKind {
    label: &'static str,
    hint: &'static str,
    text: &'static str,
    done: &'static str,
    /// The checks to tick; None = the default ones.
    checks: Option<&'static [&'static str]>,
}

const MISSION_KINDS: [MissionKind; 9] = [
    MissionKind {
        label: tr_noop!("Free"),
        hint: tr_noop!("Write the mission yourself"),
        text: "",
        done: "",
        checks: None,
    },
    MissionKind {
        label: tr_noop!("New feature"),
        hint: tr_noop!("Add something players can do"),
        text: tr_noop!(
            "Add this feature: \n\nHow a player uses it: \n\nTest it in a play test (studio_test) and add a scenario for it."
        ),
        done: tr_noop!("A play test shows a player can use it"),
        checks: Some(&["types", "lint", "build", "perf", "unit", "playtest"]),
    },
    MissionKind {
        label: tr_noop!("Fix a bug"),
        hint: tr_noop!("Something does not work as it should"),
        text: tr_noop!(
            "Fix this bug: \n\nHow to make it happen: \n\nWhat should happen instead: \n\nFirst write a test scenario that shows the bug, then fix it."
        ),
        done: tr_noop!("The scenario that showed the bug passes"),
        checks: Some(&["types", "lint", "build", "perf", "unit", "playtest"]),
    },
    MissionKind {
        label: tr_noop!("Interface"),
        hint: tr_noop!("A screen, a menu, a button"),
        text: tr_noop!(
            "Make or change this screen: \n\nWhat it shows and when: \n\nCheck it on phone, tablet and computer (studio_ui_check, studio_views)."
        ),
        done: tr_noop!("studio_ui_check finds nothing and the screenshots look right"),
        checks: Some(&["types", "lint", "build", "perf", "views"]),
    },
    MissionKind {
        label: tr_noop!("Performance"),
        hint: tr_noop!("The game is slow or lags"),
        text: tr_noop!(
            "Make this faster: \n\nWhere it is slow: \n\nMeasure with studio_perf before and after the change."
        ),
        done: tr_noop!("studio_perf shows no warning and is better than before"),
        checks: Some(&["types", "lint", "build", "perf", "playtest"]),
    },
    MissionKind {
        label: tr_noop!("Stop cheaters"),
        hint: tr_noop!("Make sure the server does not trust players"),
        text: tr_noop!(
            "Check that players cannot cheat through the remotes of: \n\nRun studio_fuzz_remotes, fix what it finds, and check every remote on the server."
        ),
        done: tr_noop!("studio_fuzz_remotes finds no server error"),
        checks: Some(&["types", "lint", "build", "perf", "unit", "playtest"]),
    },
    MissionKind {
        label: tr_noop!("Roblox page"),
        hint: tr_noop!("Thumbnails, description, passes, badges"),
        text: tr_noop!(
            "Improve the game's page on Roblox: \n\nLook at it first (cloud_overview), then propose the changes with the images and texts ready. Change it only once I have said yes."
        ),
        done: tr_noop!("cloud_overview shows the new page"),
        checks: Some(&[]),
    },
    MissionKind {
        label: tr_noop!("Roblox event"),
        hint: tr_noop!("Something happens in the game on a date"),
        text: tr_noop!(
            "Prepare this event: \n\nFrom when to when: \n\nWhat players get: \n\nMake it private on Roblox, with its image, and show it to me before it goes public."
        ),
        done: tr_noop!("The event is on Roblox, private, with its image and the right times"),
        checks: Some(&[]),
    },
    MissionKind {
        label: tr_noop!("Review"),
        hint: tr_noop!("Check someone else's work without changing it"),
        text: tr_noop!(
            "Review the last changes to: \n\nRead them, run the play tests and the checks, and write down what is wrong or risky. Do not change the code."
        ),
        done: tr_noop!("A report lists what is wrong, or says all is good"),
        checks: Some(&[]),
    },
];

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
    let scroll = gtk::ScrolledWindow::builder()
        .child(&v)
        .min_content_height(min_height)
        .build();
    let f = gtk::Frame::builder()
        .child(&crate::dictate::frame(&v, &scroll))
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
/// The newest picture in the game's captures folder (play tests, camera views, perf…) taken since the
/// session started, three folders deep at most.
fn latest_capture(
    cfg: &rovibe_core::config::Config,
    games: &[games::Game],
    a: &Agent,
) -> Option<std::path::PathBuf> {
    let g = games.iter().find(|g| Some(g.id) == a.game_id)?;
    let dir = games::folders(cfg, g).remove("captures")?;
    let since = std::time::UNIX_EPOCH
        + std::time::Duration::from_secs(a.started_at.unwrap_or(0).max(0) as u64);
    let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    let mut todo = vec![(dir, 0)];
    while let Some((d, depth)) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let path = e.path();
            let Ok(md) = e.metadata() else {
                continue;
            };
            if md.is_dir() {
                if depth < 3 {
                    todo.push((path, depth + 1));
                }
                continue;
            }
            let picture = path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"));
            let Ok(at) = md.modified() else {
                continue;
            };
            if picture && at >= since && best.as_ref().is_none_or(|(b, _)| at > *b) {
                best = Some((at, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// What resolving a conversation does, as its buttons say it.
pub const RESOLVE_TIP: &str = tr_noop!(
    "Nothing more to say: their conversation is archived (a mission stays open), their session ends and they go on their coffee break. Writing to them later goes on with it."
);

/// When a report's day of work was, and on what: « 27 décembre 2026, de 14:05 à 18:30, Boat Race ».
fn about(r: &team::ReportRef) -> String {
    let mut s = vec![rovibe_core::seance::day_label(
        &r.day,
        rovibe_core::i18n::language(),
    )];
    if let (Some(from), Some(to)) = (&r.from, &r.to) {
        s.push(tr!("from {from} to {to}", from, to));
    }
    s.extend(r.about.iter().cloned());
    s.join(", ")
}

fn live_session<'a>(agents: &'a [Agent], slug: &str) -> Option<&'a Agent> {
    agents
        .iter()
        .filter(|a| a.employee.as_deref() == Some(slug) && a.is_active())
        .max_by_key(|a| a.id)
}

fn model_name(m: &str) -> String {
    match m {
        "opus" => "Opus".into(),
        "sonnet" => "Sonnet".into(),
        "haiku" => "Haiku".into(),
        "fable" => "Fable".into(),
        other => other.to_string(),
    }
}

fn effort_name(e: Option<&str>) -> String {
    match e {
        Some("low") => tr!("low").into(),
        Some("medium") => tr!("medium").into(),
        Some("high") => tr!("high").into(),
        Some("xhigh") => tr!("extra high").into(),
        Some(other) => other.to_string(),
        None => tr!("the model's default").into(),
    }
}

/// "Opus, high · RoVibe's pick".
/// Builds a dialog's contents again.
type Fill = Rc<dyn Fn()>;

/// Where a lesson comes from, for the user.
fn source_name(s: &str) -> String {
    match s {
        "user" => tr!("you taught it").into(),
        "coffee break" => tr!("coffee break").into(),
        s if s.starts_with("session") => tr!("during a session").into(),
        s if s.starts_with("from ") => tr!("inherited from {who}", who = &s[5..]),
        s => s.to_string(),
    }
}

fn work_label(w: &team::Work) -> String {
    let Some(m) = &w.model else {
        return tr!("their CLI's default").into();
    };
    let base = match w.effort.as_deref() {
        Some(e) => tr!(
            "{model}, effort {effort}",
            model = model_name(m),
            effort = effort_name(Some(e))
        ),
        None => model_name(m),
    };
    if w.auto {
        tr!("{w} · RoVibe's pick", w = base.as_str())
    } else {
        base
    }
}

/// The session to open when you talk to an employee: the one they work in, or the one idle after its
/// turn (it still takes messages). One employee works in one session at a time.
fn open_session<'a>(agents: &'a [Agent], slug: &str) -> Option<&'a Agent> {
    live_session(agents, slug).or_else(|| {
        agents
            .iter()
            .filter(|a| {
                a.employee.as_deref() == Some(slug)
                    && rovibe_core::agents::OPEN.contains(&a.state.as_str())
            })
            .max_by_key(|a| a.id)
    })
}

impl TeamPage {
    pub fn new(ctx: Shared, act: TeamActions) -> Rc<TeamPage> {
        let me: Rc<RefCell<std::rc::Weak<TeamPage>>> = Rc::default();
        let office = {
            let (me, me2) = (me.clone(), me.clone());
            Office::new(
                Rc::new(move |h| {
                    if let Some(p) = me.borrow().upgrade() {
                        p.on_hit(h);
                    }
                }),
                Rc::new(move |slug, x, y| {
                    if let Some(p) = me2.borrow().upgrade() {
                        p.employee_menu(&slug, x, y);
                    }
                }),
            )
        };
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
        // Header: whose team, the three views and the hiring button.
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        head.set_margin_top(14);
        head.set_margin_start(20);
        head.set_margin_end(20);
        let title = gtk::Label::new(Some(tr!("The team")));
        title.add_css_class("title-1");
        title.set_xalign(0.0);
        head.append(&title);
        let subtitle = gtk::Label::new(None);
        subtitle.add_css_class("rv-subtitle");
        subtitle.set_xalign(0.0);
        subtitle.set_hexpand(true);
        subtitle.set_ellipsize(gtk::pango::EllipsizeMode::End);
        subtitle.set_valign(gtk::Align::Center);
        head.append(&subtitle);
        let as_office = gtk::ToggleButton::with_label(tr!("Office"));
        let as_list = gtk::ToggleButton::with_label(tr!("List"));
        let as_screens = gtk::ToggleButton::with_label(tr!("Screens"));
        as_screens.set_tooltip_text(Some(tr!(
            "Their screens: the CLIs open in this window (click a computer in the office)"
        )));
        as_list.set_group(Some(&as_office));
        as_screens.set_group(Some(&as_office));
        as_office.set_active(true);
        let switch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switch.add_css_class("rv-seg");
        switch.set_valign(gtk::Align::Center);
        switch.append(&as_office);
        switch.append(&as_list);
        switch.append(&as_screens);
        head.append(&switch);
        let hire = gtk::Button::with_label(tr!("Recruit…"));
        hire.add_css_class("suggested-action");
        hire.set_valign(gtk::Align::Center);
        head.append(&hire);
        let views = gtk::Stack::new();
        views.set_transition_type(gtk::StackTransitionType::Crossfade);
        let office_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
        office_box.set_margin_top(12);
        office_box.set_margin_bottom(18);
        office_box.set_margin_start(12);
        office_box.set_margin_end(12);
        office_box.append(&office.root);
        let inbox = adw::PreferencesGroup::builder()
            .title(tr!("Waiting for you"))
            .build();
        office_box.append(
            &adw::Clamp::builder()
                .maximum_size(900)
                .child(&inbox)
                .build(),
        );
        views.add_named(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&office_box)
                .build(),
            Some("office"),
        );
        views.add_named(&scroll, Some("list"));
        let banner = adw::Banner::new("");
        banner.set_button_label(Some(tr!("Try again")));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&head);
        root.append(&banner);
        root.append(&views);
        for (b, name) in [
            (&as_office, "office"),
            (&as_list, "list"),
            (&as_screens, "screens"),
        ] {
            let v = views.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    v.set_visible_child_name(name);
                }
            });
        }
        let page = Rc::new(TeamPage {
            root: root.upcast(),
            ctx,
            act,
            office,
            inbox,
            inbox_rows: RefCell::default(),
            content,
            views: views.clone(),
            as_office,
            as_screens,
            subtitle,
            banner: banner.clone(),
            game: RefCell::default(),
            on_view: RefCell::default(),
            data: RefCell::default(),
            shown: RefCell::default(),
            expanded: RefCell::default(),
            known: RefCell::default(),
            timer: Cell::new(false),
        });
        *me.borrow_mut() = Rc::downgrade(&page);
        {
            // `rovibe team list` asks udisks to mount the disk again, then the page reads it.
            let p = Rc::downgrade(&page);
            banner.connect_button_clicked(move |b| {
                b.set_sensitive(false);
                let p = p.clone();
                let b = b.clone();
                run_rovibe(vec!["team".into(), "list".into()], move |_| {
                    b.set_sensitive(true);
                    if let Some(p) = p.upgrade() {
                        p.reload(true);
                    }
                });
            });
        }
        {
            let p = Rc::downgrade(&page);
            hire.connect_clicked(move |_| {
                if let Some(p) = p.upgrade() {
                    p.hire_dialog();
                }
            });
        }
        {
            let p = Rc::downgrade(&page);
            views.connect_visible_child_name_notify(move |_| {
                if let Some(p) = p.upgrade() {
                    let f = p.on_view.borrow().clone();
                    if let Some(f) = f {
                        f();
                    }
                }
            });
        }
        let weak = Rc::downgrade(&page);
        page.root.connect_map(move |_| {
            if let Some(p) = weak.upgrade() {
                p.reload(true);
                p.watch();
            }
        });
        page
    }

    /// Puts the screens (the window's terminals) in the third view, and their tools (tiles) in the
    /// header, before the hiring button.
    pub fn set_screens(&self, w: &gtk::Widget, tools: &gtk::Widget) {
        self.views.add_named(w, Some("screens"));
        tools.set_valign(gtk::Align::Center);
        if let Some(head) = self.as_office.parent().and_then(|s| s.parent()) {
            if let Some(hire) = head.last_child() {
                tools.insert_before(&head, Some(&hire));
            }
        }
    }

    /// Shows the screens view.
    pub fn show_screens(&self) {
        self.as_screens.set_active(true);
    }

    /// Whether the screens view is the one shown.
    pub fn screens_shown(&self) -> bool {
        self.views.visible_child_name().as_deref() == Some("screens")
    }

    /// Called when the view changes (office, list, screens).
    pub fn connect_view_changed(&self, f: Rc<dyn Fn()>) {
        *self.on_view.borrow_mut() = Some(f);
    }

    /// Shows the team of this game.
    pub fn set_game(self: &Rc<Self>, slug: Option<&str>) {
        let slug = slug.map(str::to_string);
        if *self.game.borrow() == slug {
            return;
        }
        *self.game.borrow_mut() = slug;
        if self.root.is_mapped() {
            self.reload(true);
        }
    }

    /// The hiring dialog, for the window's "+ Recruit" button.
    pub fn recruit(self: &Rc<Self>) {
        self.hire_dialog();
    }

    /// Opens the messaging window of an employee (as a click on them in the office).
    pub fn talk_to(self: &Rc<Self>, slug: &str) {
        if self.data.borrow().index(slug).is_none() {
            self.reload(true);
        }
        self.as_office.set_active(true);
        self.on_hit(Hit::Person(slug.to_string()));
    }

    /// Opens an employee's profile (as a click on their name plate).
    pub fn show_profile(self: &Rc<Self>, slug: &str) {
        if self.data.borrow().index(slug).is_none() {
            self.reload(true);
        }
        self.on_hit(Hit::Plate(slug.to_string()));
    }

    /// Opens the report of an employee's mission.
    pub fn show_mission_report(self: &Rc<Self>, slug: &str, mission: &str) {
        let Some(env) = self.env() else {
            return;
        };
        let game = team::mission(&env, slug, mission).ok().and_then(|m| m.game);
        self.mission_report_dialog(&env, slug, mission, game);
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
            let listed = env.as_ref().map(|e| team::list(e, false));
            // A team that cannot be read (its disk is not mounted) is not an empty team: say so.
            match &listed {
                Some(Err(e)) => {
                    self.banner.set_title(&glib::markup_escape_text(&tr!(
                        "The team cannot be read, nothing was changed: {e}",
                        e = format!("{e:#}")
                    )));
                    self.banner.set_revealed(true);
                }
                _ => self.banner.set_revealed(false),
            }
            (
                listed.and_then(|r| r.ok()).unwrap_or_default(),
                rovibe_core::agents::list(&c.db, false, None).unwrap_or_default(),
                games::list_active(&c.db, env.as_ref().map(|e| e.name.as_str()))
                    .unwrap_or_default(),
            )
        };
        // The selected game's team: the people who work on it (no game listed: on every game).
        let game = self.game.borrow().clone();
        let people: Vec<Employee> = people
            .into_iter()
            .filter(|e| team::works_on(&e.profile, game.as_deref()))
            .collect();
        let game_name = game
            .as_ref()
            .and_then(|s| games.iter().find(|g| &g.slug == s))
            .map(|g| g.name.clone());
        self.subtitle.set_text(&match &game_name {
            Some(g) => tr!("{game} · {n} employee(s)", game = g, n = people.len()),
            None => tr!("{n} employee(s)", n = people.len()),
        });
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
        // Who finished something the user has not looked at.
        let finished: Vec<bool> = {
            let c = self.ctx.borrow();
            people
                .iter()
                .map(|e| rovibe_core::agents::unseen(&c.paths, &agents, &e.profile.slug).is_some())
                .collect()
        };
        let interns: Vec<usize> = agents
            .iter()
            .filter(|a| a.employee.is_some() && a.is_active())
            .map(|a| rovibe_core::interns::list(&self.ctx.borrow().paths, a.id).len())
            .collect();
        // What each working employee's screen shows: the newest Studio capture of their session.
        let captures: Vec<Option<std::path::PathBuf>> = {
            let c = self.ctx.borrow();
            people
                .iter()
                .map(|e| {
                    live_session(&agents, &e.profile.slug)
                        .filter(|a| a.state != "waiting")
                        .and_then(|a| latest_capture(&c.config, &games, a))
                })
                .collect()
        };
        // Who talks with whom right now (a colleague may be on another game's team).
        let talks: Vec<Option<Talk>> = {
            let c = self.ctx.borrow();
            let name = |slug: String| {
                env.as_ref()
                    .and_then(|env| team::get(env, &slug).ok())
                    .map(|e| e.profile.name)
                    .unwrap_or(slug)
            };
            people
                .iter()
                .map(|e| {
                    let (env, slug) = (env.as_ref()?, &e.profile.slug);
                    let live = live_session(&agents, slug)?;
                    rovibe_core::teamtalk::waits_for(&c.db, &env.name, slug)
                        .map(|s| Talk::Asks(name(s)))
                        .or_else(|| {
                            rovibe_core::teamtalk::answering(&c.db, live.id)
                                .map(|s| Talk::Answers(name(s)))
                        })
                })
                .collect()
        };
        let sig = format!(
            "{game:?}|{talks:?}|{captures:?}|{finished:?}|{:?}|{interns:?}|{:?}|{:?}|{:?}|{:?}",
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
        // The reserve's shelf (cheap counts: the office redraws only when they change).
        {
            let c = self.ctx.borrow();
            let to_review = rovibe_core::assets::search(
                &c.db,
                &rovibe_core::assets::Query {
                    to_review: true,
                    limit: 100,
                    ..Default::default()
                },
            )
            .map(|h| h.len() as i64)
            .unwrap_or(0);
            self.office.set_reserve(Reserve {
                assets: rovibe_core::assets::count(&c.db).unwrap_or(0),
                reused: rovibe_core::assets::reuse_counts(
                    &c.db,
                    rovibe_core::util::now() - 30 * 86400,
                )
                .map(|r| r.0)
                .unwrap_or(0),
                to_review,
            });
        }
        if !force && *self.shown.borrow() == sig {
            return;
        }
        *self.shown.borrow_mut() = sig;
        self.office.set_people(
            people
                .iter()
                .zip(&missions)
                .zip(captures)
                .zip(talks)
                .zip(finished)
                .map(|((((e, ms), capture), talk), finished)| {
                    let p = &e.profile;
                    let live = live_session(&agents, &p.slug);
                    let doing = match live {
                        Some(a) if a.state == "waiting" => Doing::Waiting,
                        Some(_) => Doing::Working,
                        None if finished => Doing::Done,
                        None => Doing::Free,
                    };
                    let mission = live
                        .and_then(|a| a.mission.as_ref())
                        .and_then(|id| ms.iter().find(|m| &m.id == id))
                        .or_else(|| ms.iter().find(|m| m.state == "open"))
                        .map(|m| m.title.clone());
                    let interns = live
                        .map(|a| {
                            rovibe_core::interns::list(&self.ctx.borrow().paths, a.id)
                                .into_iter()
                                .map(|i| match i.task {
                                    Some(t) => format!("{t} ({})", i.kind),
                                    None => i.kind,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Person {
                        talk,
                        interns,
                        slug: p.slug.clone(),
                        name: p.name.clone(),
                        role: match &p.specialty {
                            Some(sp) => format!("{} · {sp}", cli_name(&p.cli)),
                            None => cli_name(&p.cli),
                        },
                        doing,
                        unread: e.unread_reports,
                        mission,
                        capture: capture.filter(|_| doing == Doing::Working),
                        look: rovibe_core::look::get(&e.dir),
                    }
                })
                .collect(),
        );
        *self.data.borrow_mut() = Snapshot {
            env: env.clone(),
            people: people.clone(),
            missions: missions.clone(),
            reports: reports.clone(),
            agents: agents.clone(),
            games: games.clone(),
        };
        self.fill_inbox();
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
        if people.is_empty() && self.banner.is_revealed() {
            // The team could not be read (the banner says why): no "recruit your first employee".
            self.content.append(
                &adw::StatusPage::builder()
                    .icon_name("drive-harddisk-symbolic")
                    .title(tr!("The team is out of reach"))
                    .description(tr!(
                        "Their folder is on a disk that is not mounted. Plug it in or mount it, then press Try again: \
                         nothing was changed or deleted."
                    ))
                    .vexpand(true)
                    .build(),
            );
            return;
        }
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
            // Their open session, idle ones too: never a second session for the same employee.
            let live = open_session(agents, &p.slug).map(|a| a.id);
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
                    chat: false,
                    open: true,
                    checks: vec![],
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
            give.connect_clicked(move |_| me.new_mission(&slug, &gs));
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
            let used = usage::of_mission(&self.ctx.borrow().paths, agents, &p.slug, &m.id);
            if used.answers > 0 {
                s.push(usage::short(&used));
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
            let report = gtk::Button::from_icon_name("document-properties-symbolic");
            report.set_valign(gtk::Align::Center);
            report.add_css_class("flat");
            report.set_tooltip_text(Some(tr!("What changed, the checks, the screenshots")));
            {
                let (me, env, slug, id) = (self.clone(), env.clone(), p.slug.clone(), m.id.clone());
                let game = m
                    .game
                    .clone()
                    .or_else(|| their_games.first().map(|g| g.slug.clone()));
                report.connect_clicked(move |_| {
                    me.mission_report_dialog(&env, &slug, &id, game.clone());
                });
            }
            r.add_suffix(&report);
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
                        chat: false,
                        open: true,
                        checks: vec![],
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
            let title = if rp.read {
                glib::markup_escape_text(&rp.title).to_string()
            } else {
                format!("<b>{}</b>", glib::markup_escape_text(&rp.title))
            };
            let r = adw::ActionRow::builder()
                .title(tr!("Report: {t}", t = title))
                .subtitle(glib::markup_escape_text(&about(rp)).as_str())
                .activatable(true)
                .build();
            r.add_prefix(&gtk::Image::from_icon_name(if rp.read {
                "mail-read-symbolic"
            } else {
                "mail-unread-symbolic"
            }));
            let me = self.clone();
            let (slug, file, env) = (p.slug.clone(), rp.file.clone(), env.clone());
            r.connect_activated(move |_| me.read_report(&env, &slug, &file));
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

    /// Who waits for an answer, who finished, and the reports not read yet.
    fn fill_inbox(self: &Rc<Self>) {
        for r in self.inbox_rows.take() {
            self.inbox.remove(&r);
        }
        let d = self.data.borrow();
        let mut rows: Vec<adw::ActionRow> = vec![];
        for (i, e) in d.people.iter().enumerate() {
            let p = &e.profile;
            if let Some(a) = live_session(&d.agents, &p.slug).filter(|a| a.state == "waiting") {
                let r = adw::ActionRow::builder()
                    .title(
                        glib::markup_escape_text(&tr!(
                            "{name} waits for you",
                            name = p.name.as_str()
                        ))
                        .as_str(),
                    )
                    .subtitle(
                        glib::markup_escape_text(a.waiting_for.as_deref().unwrap_or_default())
                            .as_str(),
                    )
                    .activatable(true)
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name("dialog-question-symbolic"));
                r.add_suffix(&self.resolve_button(&p.slug, &p.name));
                let (me, id) = (self.clone(), a.id);
                r.connect_activated(move |_| (me.act.open_agent)(id));
                rows.push(r);
            }
            let done = rovibe_core::agents::unseen(&self.ctx.borrow().paths, &d.agents, &p.slug);
            if let Some(a) = done {
                let r = adw::ActionRow::builder()
                    .title(
                        glib::markup_escape_text(&tr!(
                            "{name} has finished",
                            name = p.name.as_str()
                        ))
                        .as_str(),
                    )
                    .subtitle(
                        glib::markup_escape_text(a.last_message.as_deref().unwrap_or_default())
                            .as_str(),
                    )
                    .activatable(true)
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name("object-select-symbolic"));
                let (me, slug) = (self.clone(), p.slug.clone());
                r.connect_activated(move |_| me.on_hit(Hit::Person(slug.clone())));
                rows.push(r);
            }
            for rp in d.reports[i].iter().filter(|r| !r.read).take(3) {
                let r = adw::ActionRow::builder()
                    .title(
                        glib::markup_escape_text(&tr!(
                            "{name}: {t}",
                            name = p.name.as_str(),
                            t = rp.title.as_str()
                        ))
                        .as_str(),
                    )
                    .subtitle(glib::markup_escape_text(&about(rp)).as_str())
                    .activatable(true)
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name("mail-unread-symbolic"));
                let me = self.clone();
                let (env, slug, file) = (d.env.clone(), p.slug.clone(), rp.file.clone());
                r.connect_activated(move |_| {
                    if let Some(env) = &env {
                        me.read_report(env, &slug, &file);
                    }
                });
                rows.push(r);
            }
        }
        drop(d);
        if rows.is_empty() {
            rows.push(
                adw::ActionRow::builder()
                    .title(tr!("Nothing waits for you: no question, no unread report."))
                    .build(),
            );
        }
        let mut kept = vec![];
        for r in rows {
            self.inbox.add(&r);
            kept.push(r.upcast());
        }
        *self.inbox_rows.borrow_mut() = kept;
    }

    /// The button that resolves the conversation of an employee who waits for you.
    fn resolve_button(self: &Rc<Self>, slug: &str, name: &str) -> gtk::Button {
        let b = gtk::Button::with_label(tr!("Resolve"));
        b.set_valign(gtk::Align::Center);
        b.set_tooltip_text(Some(rovibe_core::i18n::tr(RESOLVE_TIP)));
        let (me, slug, name) = (self.clone(), slug.to_string(), name.to_string());
        b.connect_clicked(move |b| {
            b.set_sensitive(false);
            me.resolve(&slug, &name);
        });
        b
    }

    /// A click in the office.
    fn on_hit(self: &Rc<Self>, h: Hit) {
        let slug = match &h {
            Hit::Recruit => return self.hire_dialog(),
            Hit::Floor(_) => return,
            Hit::Reserve => return (self.act.open_assets)(),
            Hit::Person(s) | Hit::Screen(s) | Hit::Reports(s) | Hit::Board(s) | Hit::Plate(s) => {
                s.clone()
            }
        };
        let d = self.data.borrow();
        let Some(i) = d.index(&slug) else { return };
        let e = d.people[i].clone();
        let games = d.their_games(i);
        let live = open_session(&d.agents, &slug).map(|a| a.id);
        drop(d);
        match h {
            Hit::Person(_) => {
                let me = self.clone();
                crate::chat::open(
                    &self.root,
                    self.ctx.clone(),
                    crate::chat::ChatArgs {
                        slug,
                        name: e.profile.name.clone(),
                        cli: e.profile.cli.clone(),
                        games,
                        game: self.game.borrow().clone(),
                        per_game: team::is_video_editor(e.profile.specialty.as_deref()),
                        start: Rc::new(move |req, done| {
                            let me2 = me.clone();
                            (me.act.start)(
                                req,
                                Rc::new(move |r| {
                                    done(r);
                                    me2.reload(true);
                                }),
                            )
                        }),
                        open_agent: self.act.open_agent.clone(),
                        toast: self.act.toast.clone(),
                        resolve: {
                            let (me, slug, name) =
                                (self.clone(), e.profile.slug.clone(), e.profile.name.clone());
                            Rc::new(move || me.resolve(&slug, &name))
                        },
                        seen: {
                            let me = self.clone();
                            Rc::new(move || {
                                (me.act.seen)();
                                me.reload(false);
                            })
                        },
                    },
                );
            }
            Hit::Screen(_) => match live {
                Some(id) => (self.act.open_agent)(id),
                None => match games.first() {
                    Some(g) => self.start(AgentRequest {
                        game: g.slug.clone(),
                        task: String::new(),
                        name: None,
                        model: None,
                        permission_mode: None,
                        employee: Some(slug),
                        mission: None,
                        chat: false,
                        open: true,
                        checks: vec![],
                    }),
                    None => (self.act.toast)(tr!("Add a game first.")),
                },
            },
            Hit::Reports(_) => self.reports_dialog(i),
            Hit::Board(_) => self.missions_dialog(i),
            Hit::Plate(_) => self.profile_dialog(i),
            _ => {}
        }
    }

    /// The menu of a right click on an employee: talk, change their model, what they learned, profile.
    fn employee_menu(self: &Rc<Self>, slug: &str, x: f64, y: f64) {
        let d = self.data.borrow();
        let Some(i) = d.index(slug) else { return };
        let (Some(env), e) = (d.env.clone(), d.people[i].clone()) else {
            return;
        };
        let busy = live_session(&d.agents, slug).is_some();
        let waiting = live_session(&d.agents, slug).is_some_and(|a| a.state == "waiting");
        drop(d);
        let pop = gtk::Popover::new();
        pop.add_css_class("menu");
        pop.set_parent(&self.office.root);
        pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        pop.set_position(gtk::PositionType::Bottom);
        pop.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        list.set_margin_top(6);
        list.set_margin_bottom(6);
        list.set_margin_start(6);
        list.set_margin_end(6);
        let name = gtk::Label::new(Some(&e.profile.name));
        name.add_css_class("heading");
        name.set_xalign(0.0);
        name.set_margin_start(8);
        list.append(&name);
        let work = gtk::Label::new(Some(&if e.profile.cli == "claude" {
            work_label(&e.work)
        } else {
            cli_name(&e.profile.cli)
        }));
        work.add_css_class("dim-label");
        work.add_css_class("caption");
        work.set_xalign(0.0);
        work.set_margin_start(8);
        work.set_margin_bottom(4);
        list.append(&work);
        let item = |icon: &str, label: &str| -> gtk::Button {
            let b = gtk::Button::new();
            b.add_css_class("flat");
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.append(&gtk::Image::from_icon_name(icon));
            let l = gtk::Label::new(Some(label));
            l.set_xalign(0.0);
            l.set_hexpand(true);
            row.append(&l);
            b.set_child(Some(&row));
            list.append(&b);
            b
        };
        let talk = item("mail-unread-symbolic", tr!("Talk"));
        if team::is_video_editor(e.profile.specialty.as_deref()) {
            let video = item("camera-video-symbolic", tr!("New video…"));
            let (me, pop, slug) = (self.clone(), pop.clone(), slug.to_string());
            video.connect_clicked(move |_| {
                pop.popdown();
                me.show_mission_dialog(&slug);
            });
        }
        let model = item("emblem-system-symbolic", tr!("Change their model…"));
        let learned = item(
            "accessories-dictionary-symbolic",
            &match e.proposed {
                0 => tr!("What they learned ({n})", n = e.playbook),
                m => tr!("What they learned ({n}, {m} to check)", n = e.playbook, m),
            },
        );
        let profile = item("avatar-default-symbolic", tr!("Profile and settings…"));
        if waiting {
            let resolve = item("object-select-symbolic", tr!("Resolve the conversation"));
            resolve.set_tooltip_text(Some(rovibe_core::i18n::tr(RESOLVE_TIP)));
            let (me, pop, slug, name) = (
                self.clone(),
                pop.clone(),
                slug.to_string(),
                e.profile.name.clone(),
            );
            resolve.connect_clicked(move |_| {
                pop.popdown();
                me.resolve(&slug, &name);
            });
        }
        pop.set_child(Some(&list));
        {
            let (me, pop, slug) = (self.clone(), pop.clone(), slug.to_string());
            talk.connect_clicked(move |_| {
                pop.popdown();
                me.on_hit(Hit::Person(slug.clone()));
            });
        }
        if e.profile.cli == "claude" {
            let (me, p2, env, e) = (self.clone(), pop.clone(), env.clone(), e.clone());
            model.connect_clicked(move |_| {
                let me2 = me.clone();
                let pick = me.work_picker(&env, &e, busy, &p2, Rc::new(move |_| me2.reload(true)));
                p2.set_child(Some(&pick));
            });
        } else {
            model.set_sensitive(false);
            model.set_tooltip_text(Some(&tr!(
                "Their model is chosen in {cli}",
                cli = cli_name(&e.profile.cli)
            )));
        }
        {
            let (me, pop, slug) = (self.clone(), pop.clone(), slug.to_string());
            learned.connect_clicked(move |_| {
                pop.popdown();
                me.playbook_dialog(&slug);
            });
        }
        {
            let (me, pop) = (self.clone(), pop.clone());
            profile.connect_clicked(move |_| {
                pop.popdown();
                me.profile_dialog(i);
            });
        }
        pop.popup();
    }

    /// What an employee learned (their playbook): accept a proposed lesson, teach one, or remove one for
    /// good (it goes to OUBLIS.md and is never learned again), and allow a forgotten one again.
    fn playbook_dialog(self: &Rc<Self>, slug: &str) {
        let Some(env) = self.env() else { return };
        let Ok(e) = team::get(&env, slug) else { return };
        let name = e.profile.name.clone();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let dialog = adw::Dialog::builder()
            .title(tr!("What {name} learned", name = name.as_str()))
            .content_width(640)
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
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
        dialog.set_child(Some(&view));
        let fill: Rc<RefCell<Option<Fill>>> = Rc::default();
        let refill = {
            let fill = fill.clone();
            move || {
                if let Some(f) = fill.borrow().clone() {
                    glib::idle_add_local_once(move || f());
                }
            }
        };
        let f: Fill = {
            let (me, env, slug, name, body) = (
                self.clone(),
                env.clone(),
                slug.to_string(),
                name.clone(),
                body.clone(),
            );
            let refill = refill.clone();
            Rc::new(move || {
                while let Some(c) = body.first_child() {
                    body.remove(&c);
                }
                let (git, max) = {
                    let c = me.ctx.borrow();
                    (c.config.memory.git, c.config.memory.carnet_max)
                };
                let lessons = team::playbook(&env, &slug).unwrap_or_default();
                let forgotten = team::forgotten(&env, &slug).unwrap_or_default();
                let intro = gtk::Label::new(Some(&tr!(
                    "{name} reads these lessons at the start of each session. They come from what you corrected, from their missions and from their coffee breaks. Remove a useless one: {name} forgets it and won't learn it again, nor will their coffee break.",
                    name = name.as_str()
                )));
                intro.set_wrap(true);
                intro.set_xalign(0.0);
                intro.add_css_class("dim-label");
                body.append(&intro);
                // After a change: say it, show the list again, update the office.
                let done = {
                    let (me, refill) = (me.clone(), refill.clone());
                    Rc::new(move |r: anyhow::Result<team::PlaybookChange>, ok: String| {
                        match r {
                            Ok(_) => (me.act.toast)(&ok),
                            Err(e) => (me.act.toast)(&e.to_string()),
                        }
                        refill();
                        me.reload(true);
                    })
                };
                let row_of = |b: &team::Bullet| -> adw::ActionRow {
                    let mut meta: Vec<String> = vec![];
                    if let Some(d) = &b.date {
                        meta.push(d.clone());
                    }
                    if let Some(s) = &b.source {
                        meta.push(source_name(s));
                    }
                    if b.useful > 0 {
                        meta.push(tr!("helped {n} time(s)", n = b.useful));
                    }
                    if b.harmful > 0 {
                        meta.push(tr!("misled {n} time(s)", n = b.harmful));
                    }
                    let r = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&b.text).as_str())
                        .subtitle(glib::markup_escape_text(&meta.join(" · ")).as_str())
                        .build();
                    let forget = gtk::Button::from_icon_name("user-trash-symbolic");
                    forget.set_valign(gtk::Align::Center);
                    forget.add_css_class("flat");
                    forget.set_tooltip_text(Some(tr!("Remove: they won't learn it again")));
                    let (env, slug, id, done, text) = (
                        env.clone(),
                        slug.clone(),
                        b.id.clone(),
                        done.clone(),
                        b.text.clone(),
                    );
                    forget.connect_clicked(move |_| {
                        done(
                            team::playbook_forget(&env, &slug, &id, git, max),
                            tr!("Forgotten: « {t} »", t = text.as_str()),
                        )
                    });
                    r.add_suffix(&forget);
                    r
                };
                let proposed: Vec<&team::Bullet> = lessons.iter().filter(|b| b.proposed).collect();
                if !proposed.is_empty() {
                    let g = adw::PreferencesGroup::builder()
                        .title(tr!("Waiting for your yes"))
                        .description(tr!(
                            "They noticed these, but they only count once you accept them."
                        ))
                        .build();
                    for b in proposed {
                        let r = row_of(b);
                        let yes = gtk::Button::from_icon_name("object-select-symbolic");
                        yes.set_valign(gtk::Align::Center);
                        yes.add_css_class("flat");
                        yes.set_tooltip_text(Some(tr!("Accept this lesson")));
                        let (env, slug, id, done) =
                            (env.clone(), slug.clone(), b.id.clone(), done.clone());
                        yes.connect_clicked(move |_| {
                            done(
                                team::playbook_accept(&env, &slug, &id, git, max),
                                tr!("Lesson accepted").to_string(),
                            )
                        });
                        r.add_suffix(&yes);
                        g.add(&r);
                    }
                    body.append(&g);
                }
                let kept: Vec<&team::Bullet> = lessons.iter().filter(|b| !b.proposed).collect();
                let g = adw::PreferencesGroup::builder()
                    .title(tr!("Lessons ({n})", n = kept.len()))
                    .build();
                if kept.len() > max {
                    g.set_description(Some(&tr!(
                        "More than {max}: the next weekly coffee break merges those that say the same thing.",
                        max
                    )));
                }
                if kept.is_empty() {
                    g.add(
                        &adw::ActionRow::builder()
                            .title(tr!(
                                "Nothing yet: they learn during their missions and coffee breaks."
                            ))
                            .build(),
                    );
                }
                for b in kept {
                    g.add(&row_of(b));
                }
                let teach = adw::EntryRow::builder()
                    .title(tr!("Teach them something (one short rule)"))
                    .show_apply_button(true)
                    .build();
                {
                    let (env, slug, done) = (env.clone(), slug.clone(), done.clone());
                    teach.connect_apply(move |en| {
                        let t = en.text().trim().to_string();
                        if t.is_empty() {
                            return;
                        }
                        done(
                            team::playbook_add(&env, &slug, &t, "user", git, max),
                            tr!("Lesson added").to_string(),
                        )
                    });
                }
                g.add(&teach);
                body.append(&g);
                if !forgotten.is_empty() {
                    let g = adw::PreferencesGroup::builder()
                        .title(tr!("Forgotten at your request ({n})", n = forgotten.len()))
                        .description(tr!(
                            "Never learned again. Put one back if you removed it by mistake."
                        ))
                        .build();
                    for t in &forgotten {
                        let r = adw::ActionRow::builder()
                            .title(glib::markup_escape_text(t).as_str())
                            .build();
                        r.add_css_class("dim-label");
                        let back = gtk::Button::from_icon_name("edit-undo-symbolic");
                        back.set_valign(gtk::Align::Center);
                        back.add_css_class("flat");
                        back.set_tooltip_text(Some(tr!("Put it back in the playbook")));
                        let (env, slug, t, done) =
                            (env.clone(), slug.clone(), t.clone(), done.clone());
                        back.connect_clicked(move |_| {
                            done(
                                team::playbook_unforget(&env, &slug, &t, git, max),
                                tr!("Back in the playbook").to_string(),
                            )
                        });
                        r.add_suffix(&back);
                        g.add(&r);
                    }
                    body.append(&g);
                }
            })
        };
        *fill.borrow_mut() = Some(f.clone());
        // The closures hold the fill through `fill`: let it go with the dialog.
        dialog.connect_closed(move |_| {
            fill.borrow_mut().take();
        });
        f();
        dialog.present(Some(&self.root));
    }

    /// A dialog with a list of rows.
    fn list_dialog(
        &self,
        title: &str,
        rows: Vec<gtk::Widget>,
        empty: &str,
        extra: Option<gtk::Widget>,
    ) -> adw::Dialog {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let group = adw::PreferencesGroup::new();
        if rows.is_empty() {
            group.add(&adw::ActionRow::builder().title(empty).build());
        }
        for r in rows {
            group.add(&r);
        }
        body.append(&group);
        if let Some(x) = extra {
            body.append(&x);
        }
        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(600)
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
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
        dialog.set_child(Some(&view));
        dialog.present(Some(&self.root));
        dialog
    }

    fn reports_dialog(self: &Rc<Self>, i: usize) {
        let d = self.data.borrow();
        let (Some(env), e) = (d.env.clone(), d.people[i].clone()) else {
            return;
        };
        let reports = d.reports[i].clone();
        drop(d);
        let holder: Rc<RefCell<Option<adw::Dialog>>> = Rc::default();
        let rows: Vec<gtk::Widget> = reports
            .iter()
            .take(40)
            .map(|rp| {
                let title = if rp.read {
                    glib::markup_escape_text(&rp.title).to_string()
                } else {
                    format!("<b>{}</b>", glib::markup_escape_text(&rp.title))
                };
                let r = adw::ActionRow::builder()
                    .title(title)
                    .subtitle(glib::markup_escape_text(&about(rp)).as_str())
                    .activatable(true)
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name(if rp.read {
                    "mail-read-symbolic"
                } else {
                    "mail-unread-symbolic"
                }));
                let me = self.clone();
                let (slug, file, env) = (e.profile.slug.clone(), rp.file.clone(), env.clone());
                let holder = holder.clone();
                r.connect_activated(move |_| {
                    if let Some(d) = holder.borrow().as_ref() {
                        d.close();
                    }
                    me.read_report(&env, &slug, &file);
                });
                r.upcast()
            })
            .collect();
        // Only Claude Code's conversations can be read back.
        let write = (e.profile.cli == "claude").then(|| {
            let b = gtk::Button::with_label(tr!("Write the report now"));
            b.add_css_class("pill");
            b.set_halign(gtk::Align::Center);
            b.set_tooltip_text(Some(tr!(
                "A small model puts in order what you did together since the last report"
            )));
            let (me, env, e, holder) = (self.clone(), env.clone(), e.clone(), holder.clone());
            b.connect_clicked(move |b| {
                b.set_sensitive(false);
                b.set_label(tr!("Writing the report…"));
                me.write_report(&env, &e, &holder, b);
            });
            b
        });
        let d = self.list_dialog(
            &tr!("{name}'s reports", name = e.profile.name.as_str()),
            rows,
            tr!(
                "No report yet. One is written after each day of work, when they have been quiet for a while."
            ),
            write.map(|b| b.upcast()),
        );
        *holder.borrow_mut() = Some(d);
    }

    /// Has the report of the day written now, then opens it.
    fn write_report(
        self: &Rc<Self>,
        env: &Environment,
        e: &Employee,
        pile: &Rc<RefCell<Option<adw::Dialog>>>,
        button: &gtk::Button,
    ) {
        let args = vec![
            "team".into(),
            "pause-cafe".into(),
            e.profile.slug.clone(),
            "--report".into(),
            "--env".into(),
            env.name.clone(),
        ];
        let (me, env, e) = (self.clone(), env.clone(), e.clone());
        let (pile, button) = (pile.clone(), button.downgrade());
        run_rovibe(args, move |r| {
            if let Some(b) = button.upgrade() {
                b.set_label(tr!("Write the report now"));
                b.set_sensitive(true);
            }
            let v = match r {
                Ok(v) => v,
                Err(err) => return (me.act.toast)(&err),
            };
            let file = v[0]["reports"]
                .as_array()
                .and_then(|l| l.last())
                .and_then(|f| f.as_str())
                .and_then(|f| std::path::Path::new(f).file_name())
                .map(|f| f.to_string_lossy().into_owned());
            let Some(file) = file else {
                return (me.act.toast)(tr!("Nothing new since the last report."));
            };
            me.reload(false);
            // The pile was closed meanwhile: the report waits on it, unread.
            let open = pile.borrow().clone().filter(|d| d.is_mapped());
            if let Some(d) = open {
                d.close();
                me.read_report(&env, &e.profile.slug, &file);
            }
        });
    }

    /// An employee's newest report, or their pile with a `/` at the end (for screenshots: ROVIBE_REPORT).
    pub fn show_report(self: &Rc<Self>, slug: &str) {
        if let Some(slug) = slug.strip_suffix('/') {
            return self.on_hit(Hit::Reports(slug.to_string()));
        }
        let d = self.data.borrow();
        let Some(i) = d.index(slug) else { return };
        let (Some(env), Some(r)) = (d.env.clone(), d.reports[i].first().cloned()) else {
            return;
        };
        drop(d);
        self.read_report(&env, slug, &r.file);
    }

    /// The chat window of an employee, as a click on them opens it (for screenshots: ROVIBE_CHAT).
    pub fn show_chat(self: &Rc<Self>, slug: &str) {
        self.on_hit(Hit::Person(slug.to_string()));
    }

    /// The right-click menu of an employee (for screenshots: ROVIBE_EMPLOYEE_MENU).
    pub fn show_employee_menu(self: &Rc<Self>, slug: &str) {
        if let Some((x, y)) = self.office.where_is(slug) {
            self.employee_menu(slug, x, y);
        }
    }

    /// What an employee learned (for screenshots: ROVIBE_LEARNED).
    pub fn show_learned(self: &Rc<Self>, slug: &str) {
        self.playbook_dialog(slug);
    }

    /// The "New mission" dialog for an employee (also for screenshots: ROVIBE_MISSION_DIALOG).
    pub fn show_mission_dialog(self: &Rc<Self>, slug: &str) {
        let d = self.data.borrow();
        let Some(i) = d.index(slug) else {
            return;
        };
        let games = d.their_games(i);
        drop(d);
        self.new_mission(slug, &games);
    }

    /// The dialog that gives work to an employee: a mission, or a video for the video editor.
    fn new_mission(self: &Rc<Self>, slug: &str, their_games: &[games::Game]) {
        let editor = {
            let d = self.data.borrow();
            d.index(slug)
                .map(|i| d.people[i].profile.clone())
                .filter(|p| team::is_video_editor(p.specialty.as_deref()))
        };
        match editor {
            Some(p) => self.video_dialog(slug, &p.name, their_games),
            None => self.mission_dialog(slug, their_games, false),
        }
    }

    fn missions_dialog(self: &Rc<Self>, i: usize) {
        let d = self.data.borrow();
        let (Some(env), e) = (d.env.clone(), d.people[i].clone()) else {
            return;
        };
        let missions = d.missions[i].clone();
        let agents = d.agents.clone();
        let games = d.their_games(i);
        drop(d);
        let holder: Rc<RefCell<Option<adw::Dialog>>> = Rc::default();
        let slug = e.profile.slug.clone();
        let rows: Vec<gtk::Widget> = missions
            .iter()
            .filter(|m| m.state == "open")
            .map(|m| {
                self.mission_row(&env, &slug, m, &agents, &games, holder.clone())
                    .upcast()
            })
            .collect();
        let extra = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let finished: Vec<&Mission> = missions
            .iter()
            .filter(|m| m.state == "done")
            .take(FINISHED_SHOWN)
            .collect();
        if !finished.is_empty() {
            let g = adw::PreferencesGroup::builder()
                .title(tr!("Recently finished"))
                .build();
            for m in finished {
                let r = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(&m.title).as_str())
                    .subtitle(
                        glib::markup_escape_text(m.game.as_deref().unwrap_or_default()).as_str(),
                    )
                    .activatable(true)
                    .build();
                r.add_suffix(&gtk::Image::from_icon_name("document-properties-symbolic"));
                let (me, env, slug, id, holder) = (
                    self.clone(),
                    env.clone(),
                    slug.clone(),
                    m.id.clone(),
                    holder.clone(),
                );
                let game = m.game.clone();
                r.connect_activated(move |_| {
                    if let Some(d) = holder.borrow().as_ref() {
                        d.close();
                    }
                    me.mission_report_dialog(&env, &slug, &id, game.clone());
                });
                g.add(&r);
            }
            extra.append(&g);
        }
        let new = gtk::Button::with_label(tr!("New mission…"));
        new.add_css_class("pill");
        new.add_css_class("suggested-action");
        new.set_halign(gtk::Align::Center);
        extra.prepend(&new);
        {
            let (me, slug, games, holder) =
                (self.clone(), slug.clone(), games.clone(), holder.clone());
            new.connect_clicked(move |_| {
                if let Some(d) = holder.borrow().as_ref() {
                    d.close();
                }
                me.new_mission(&slug, &games);
            });
        }
        let d = self.list_dialog(
            &tr!("{name}'s missions", name = e.profile.name.as_str()),
            rows,
            tr!("No open mission."),
            Some(extra.upcast()),
        );
        *holder.borrow_mut() = Some(d);
    }

    /// An open mission: continue it (or open the session on it), or close it.
    fn mission_row(
        self: &Rc<Self>,
        env: &Environment,
        slug: &str,
        m: &Mission,
        agents: &[Agent],
        their_games: &[games::Game],
        close: Rc<RefCell<Option<adw::Dialog>>>,
    ) -> adw::ActionRow {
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
        let used = usage::of_mission(&self.ctx.borrow().paths, agents, slug, &m.id);
        if used.answers > 0 {
            s.push(usage::short(&used));
        }
        let r = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&tr!("Mission: {t}", t = m.title)).as_str())
            .subtitle(glib::markup_escape_text(&s.join(" · ")).as_str())
            .build();
        let on_it = agents.iter().find(|a| {
            a.is_active()
                && a.employee.as_deref() == Some(slug)
                && a.mission.as_deref() == Some(&m.id)
        });
        let report = gtk::Button::from_icon_name("document-properties-symbolic");
        report.set_valign(gtk::Align::Center);
        report.add_css_class("flat");
        report.set_tooltip_text(Some(tr!("What changed, the checks, the screenshots")));
        {
            let (me, env, slug, id, close) = (
                self.clone(),
                env.clone(),
                slug.to_string(),
                m.id.clone(),
                close.clone(),
            );
            let game = m
                .game
                .clone()
                .or_else(|| their_games.first().map(|g| g.slug.clone()));
            report.connect_clicked(move |_| {
                if let Some(d) = close.borrow().as_ref() {
                    d.close();
                }
                me.mission_report_dialog(&env, &slug, &id, game.clone());
            });
        }
        r.add_suffix(&report);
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
            let slug = slug.to_string();
            let id = m.id.clone();
            let game = m
                .game
                .clone()
                .or_else(|| their_games.first().map(|g| g.slug.clone()));
            let close = close.clone();
            go.connect_clicked(move |_| {
                if let Some(d) = close.borrow().as_ref() {
                    d.close();
                }
                match (on_it, &game) {
                    (Some(a), _) => (me.act.open_agent)(a),
                    (None, Some(g)) => me.start(AgentRequest {
                        game: g.clone(),
                        task: String::new(),
                        name: None,
                        model: None,
                        permission_mode: None,
                        employee: Some(slug.clone()),
                        mission: Some(id.clone()),
                        chat: false,
                        open: true,
                        checks: vec![],
                    }),
                    (None, None) => (me.act.toast)(tr!("Add a game first.")),
                }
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
                slug.to_string(),
                "--set".into(),
                format!("{}=done", m.id),
                "--env".into(),
                env.name.clone(),
            ];
            done.connect_clicked(move |_| {
                if let Some(d) = close.borrow().as_ref() {
                    d.close();
                }
                let me = me.clone();
                run_rovibe(args.clone(), move |r| match r {
                    Ok(_) => me.reload(true),
                    Err(e) => (me.act.toast)(&e),
                });
            });
        }
        r.add_suffix(&done);
        r
    }

    /// The name plate: who they are, their folder, letting them go.
    fn profile_dialog(self: &Rc<Self>, i: usize) {
        let d = self.data.borrow();
        let (Some(env), e) = (d.env.clone(), d.people[i].clone()) else {
            return;
        };
        let busy = live_session(&d.agents, &e.profile.slug).is_some();
        let all_games = d.games.clone();
        drop(d);
        let p = &e.profile;
        let row = |title: &str, sub: &str| -> gtk::Widget {
            adw::ActionRow::builder()
                .title(title)
                .subtitle(glib::markup_escape_text(sub).as_str())
                .subtitle_selectable(true)
                .build()
                .upcast()
        };
        let mut rows = vec![
            row(tr!("Works with"), &cli_name(&p.cli)),
            row(
                tr!("Specialty"),
                p.specialty.as_deref().unwrap_or(tr!("does everything")),
            ),
            row(tr!("What you expect from them"), &p.expectation),
            {
                let r = adw::ActionRow::builder()
                    .title(tr!("Playbook"))
                    .subtitle(tr!(
                        "{n} lesson(s), {m} waiting for your yes",
                        n = e.playbook,
                        m = e.proposed
                    ))
                    .build();
                let see = gtk::Button::with_label(tr!("See…"));
                see.set_valign(gtk::Align::Center);
                see.set_tooltip_text(Some(tr!(
                    "What they learned: remove what is useless, they won't learn it again"
                )));
                let (me, slug) = (self.clone(), p.slug.clone());
                see.connect_clicked(move |_| me.playbook_dialog(&slug));
                r.add_suffix(&see);
                r.upcast()
            },
        ];
        if !p.traits.is_empty() {
            rows.insert(2, row(tr!("Character"), &p.traits.join(", ")));
        }
        rows.insert(1, self.games_row(&env, p, &all_games));
        if p.cli == "claude" {
            rows.insert(1, self.work_row(&env, &e, busy));
        }
        if let Some(h) = &p.hired {
            rows.push(row(tr!("Hired"), h));
        }
        if let Some(f) = &p.cloned_from {
            let who = team::get(&env, f)
                .map(|e| e.profile.name)
                .unwrap_or_else(|_| f.clone());
            rows.push(row(tr!("Cloned from"), &who));
        }
        let folder = adw::ActionRow::builder()
            .title(tr!("Their folder"))
            .subtitle(rovibe_core::util::display_path(&e.dir))
            .build();
        let open = gtk::Button::from_icon_name("folder-open-symbolic");
        open.set_valign(gtk::Align::Center);
        open.add_css_class("flat");
        open.set_tooltip_text(Some(tr!(
            "Profile, playbook, memory, reports and missions: plain files you can edit"
        )));
        {
            let (dir, me) = (e.dir.clone(), self.clone());
            open.connect_clicked(move |_| {
                let f = gtk::gio::File::for_path(&dir);
                if let Err(err) = gtk::gio::AppInfo::launch_default_for_uri(
                    &f.uri(),
                    gtk::gio::AppLaunchContext::NONE,
                ) {
                    (me.act.toast)(&err.to_string());
                }
            });
        }
        folder.add_suffix(&open);
        rows.push(folder.upcast());
        rows.push(self.look_row(&e.dir));
        let fire = gtk::Button::with_label(tr!("Let go…"));
        fire.add_css_class("destructive-action");
        fire.add_css_class("pill");
        fire.set_halign(gtk::Align::Center);
        let holder: Rc<RefCell<Option<adw::Dialog>>> = Rc::default();
        let clone = gtk::Button::with_label(tr!("Clone…"));
        clone.add_css_class("pill");
        clone.set_tooltip_text(Some(tr!(
            "Recruit someone new who starts with their experience: playbook, memory and notes"
        )));
        {
            let (me, slug, holder) = (self.clone(), p.slug.clone(), holder.clone());
            clone.connect_clicked(move |_| {
                if let Some(d) = holder.borrow().as_ref() {
                    d.close();
                }
                me.hire_dialog_from(Some(&slug));
            });
        }
        {
            let (me, slug, name, env, holder) = (
                self.clone(),
                p.slug.clone(),
                p.name.clone(),
                env.name.clone(),
                holder.clone(),
            );
            fire.connect_clicked(move |_| {
                if busy {
                    (me.act.toast)(&tr!(
                        "{name} is in a session: stop it first.",
                        name = name.as_str()
                    ));
                    return;
                }
                if let Some(d) = holder.borrow().as_ref() {
                    d.close();
                }
                me.fire_dialog(&slug, &name, &env);
            });
        }
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        actions.set_halign(gtk::Align::Center);
        fire.set_halign(gtk::Align::Fill);
        actions.append(&clone);
        actions.append(&fire);
        let d = self.list_dialog(&p.name, rows, "", Some(actions.upcast()));
        *holder.borrow_mut() = Some(d);
    }

    /// Their look in the office (drawn at random when hired), and a button for a new one.
    fn look_row(self: &Rc<Self>, dir: &std::path::Path) -> gtk::Widget {
        let describe = |l: &rovibe_core::look::Look| {
            let top = match l.top() {
                "tshirt" => tr!("T-shirt"),
                "ringer" => tr!("Ringer t-shirt"),
                "stripes" => tr!("Striped top"),
                "polo" => tr!("Polo"),
                "graphic" => tr!("T-shirt with a sun"),
                "hoodie" => tr!("Hoodie"),
                "turtleneck" => tr!("Turtleneck"),
                "overalls" => tr!("Overalls"),
                "shirt_tie" => tr!("Shirt and tie"),
                _ => tr!("Cardigan"),
            };
            let hair = match l.hairstyle() {
                "short" => tr!("short hair"),
                "long" => tr!("long hair"),
                "bun" => tr!("a bun"),
                "afro" => tr!("an afro"),
                "bald" => tr!("bald"),
                "mohawk" => tr!("a mohawk"),
                "ponytail" => tr!("a ponytail"),
                "curly" => tr!("curly hair"),
                _ => tr!("a fringe"),
            };
            let extra = match l.extra() {
                "glasses" | "round_glasses" => Some(tr!("glasses")),
                "beard" => Some(tr!("a beard")),
                "moustache" => Some(tr!("a moustache")),
                "headband" => Some(tr!("a headband")),
                "freckles" => Some(tr!("freckles")),
                "earrings" => Some(tr!("earrings")),
                _ => None,
            };
            match extra {
                Some(e) => format!("{top}, {hair}, {e}"),
                None => format!("{top}, {hair}"),
            }
        };
        let row = adw::ActionRow::builder()
            .title(tr!("Look in the office"))
            .subtitle(describe(&rovibe_core::look::get(dir)))
            .build();
        let again = gtk::Button::from_icon_name("media-playlist-shuffle-symbolic");
        again.set_valign(gtk::Align::Center);
        again.add_css_class("flat");
        again.set_tooltip_text(Some(tr!("New clothes and hair, at random")));
        {
            let (dir, me, row) = (dir.to_path_buf(), self.clone(), row.clone());
            again.connect_clicked(move |_| match rovibe_core::look::reroll(&dir) {
                Ok(l) => {
                    row.set_subtitle(&describe(&l));
                    me.reload(true);
                }
                Err(err) => (me.act.toast)(&err.to_string()),
            });
        }
        row.add_suffix(&again);
        row.upcast()
    }

    /// The model and effort they work with, and the button to change them: from their next session, or
    /// now in a new conversation that goes on from the handover note (`rovibe team work`).
    fn work_row(self: &Rc<Self>, env: &Environment, e: &Employee, busy: bool) -> gtk::Widget {
        let row = adw::ActionRow::builder()
            .title(tr!("Model"))
            .subtitle(work_label(&e.work))
            .build();
        let pop = gtk::Popover::new();
        let r = row.clone();
        let pick = self.work_picker(
            env,
            e,
            busy,
            &pop,
            Rc::new(move |w| r.set_subtitle(&work_label(w))),
        );
        pop.set_child(Some(&pick));
        let change = gtk::MenuButton::builder()
            .label(tr!("Change…"))
            .popover(&pop)
            .valign(gtk::Align::Center)
            .tooltip_text(tr!("Choose their model and effort"))
            .build();
        row.add_suffix(&change);
        row.upcast()
    }

    /// The choice of model and effort, in the popover `pop` (closed once applied); `on_work` gets the
    /// new model and effort.
    fn work_picker(
        self: &Rc<Self>,
        env: &Environment,
        e: &Employee,
        busy: bool,
        pop: &gtk::Popover,
        on_work: Rc<dyn Fn(&team::Work)>,
    ) -> gtk::Box {
        let p = &e.profile;
        let pick = gtk::Box::new(gtk::Orientation::Vertical, 8);
        pick.set_margin_top(10);
        pick.set_margin_bottom(10);
        pick.set_margin_start(10);
        pick.set_margin_end(10);
        let hint = gtk::Label::new(Some(tr!(
            "Strong models for anything that creates (code, 3D in Blender, maps, tests); cheaper ones only for simple jobs (stats, players' feedback, proofreading)."
        )));
        hint.set_wrap(true);
        hint.set_max_width_chars(38);
        hint.set_xalign(0.0);
        hint.add_css_class("dim-label");
        pick.append(&hint);
        let (auto_m, auto_e) = team::auto_work(p.specialty.as_deref());
        let auto_label = match auto_e {
            Some(_) => tr!(
                "Auto: {model}, {effort} for their specialty",
                model = model_name(auto_m),
                effort = effort_name(auto_e)
            ),
            None => tr!(
                "Auto: {model} for their specialty",
                model = model_name(auto_m)
            ),
        };
        let mut models: Vec<String> = vec![
            "auto".into(),
            "opus".into(),
            "sonnet".into(),
            "haiku".into(),
        ];
        if let Some(m) = p.model.as_ref().filter(|m| !models.contains(m)) {
            models.push(m.clone());
        }
        let model_labels: Vec<String> = models
            .iter()
            .map(|m| {
                if m == "auto" {
                    auto_label.clone()
                } else {
                    model_name(m)
                }
            })
            .collect();
        let model_dd = gtk::DropDown::from_strings(
            &model_labels.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        model_dd.set_selected(
            models
                .iter()
                .position(|m| Some(m) == p.model.as_ref())
                .unwrap_or(0) as u32,
        );
        let efforts = ["auto", "low", "medium", "high", "xhigh"];
        let effort_labels: Vec<String> = efforts
            .iter()
            .map(|x| {
                if *x == "auto" {
                    tr!("Effort: automatic").to_string()
                } else {
                    tr!("Effort: {e}", e = effort_name(Some(x)))
                }
            })
            .collect();
        let effort_dd = gtk::DropDown::from_strings(
            &effort_labels.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        effort_dd.set_selected(
            efforts
                .iter()
                .position(|x| Some(*x) == p.effort.as_deref())
                .unwrap_or(0) as u32,
        );
        pick.append(&model_dd);
        pick.append(&effort_dd);
        let apply = {
            let (me, env, slug, name, models, on_work, pop) = (
                self.clone(),
                env.name.clone(),
                p.slug.clone(),
                p.name.clone(),
                models.clone(),
                on_work.clone(),
                pop.clone(),
            );
            let (model_dd, effort_dd) = (model_dd.clone(), effort_dd.clone());
            Rc::new(move |now: bool| {
                let m = models[model_dd.selected() as usize].clone();
                let x = efforts[effort_dd.selected() as usize].to_string();
                let mut args = vec![
                    "team".to_string(),
                    "work".into(),
                    slug.clone(),
                    "--model".into(),
                    m,
                    "--effort".into(),
                    x,
                    "--env".into(),
                    env.clone(),
                ];
                if now {
                    args.push("--now".into());
                }
                pop.popdown();
                let (me, name, on_work) = (me.clone(), name.clone(), on_work.clone());
                run_rovibe(args, move |r| match r {
                    Ok(v) => {
                        let w: Option<team::Work> =
                            serde_json::from_value(v["employee"]["work"].clone()).ok();
                        if let Some(w) = &w {
                            on_work(w);
                        }
                        let label = w.as_ref().map(work_label).unwrap_or_default();
                        (me.act.toast)(&if v["session"].is_object() {
                            tr!(
                                "{n} goes on with {w} in a new conversation",
                                n = name.as_str(),
                                w = label.as_str()
                            )
                        } else {
                            tr!(
                                "{n} will work with {w} from their next session",
                                n = name.as_str(),
                                w = label.as_str()
                            )
                        });
                        me.reload(true);
                    }
                    Err(e) => (me.act.toast)(&e),
                });
            })
        };
        if busy {
            let why = gtk::Label::new(Some(tr!(
                "Now: their session ends and a new one goes on with the same mission from its handover note. The new model does not read the old conversation again, which would cost it in full."
            )));
            why.set_wrap(true);
            why.set_max_width_chars(38);
            why.set_xalign(0.0);
            why.add_css_class("dim-label");
            pick.append(&why);
            let later = gtk::Button::with_label(tr!("From their next session"));
            let now = gtk::Button::with_label(tr!("Now, in a new conversation"));
            now.add_css_class("suggested-action");
            let a = apply.clone();
            later.connect_clicked(move |_| a(false));
            let a = apply.clone();
            now.connect_clicked(move |_| a(true));
            pick.append(&later);
            pick.append(&now);
        } else {
            let ok = gtk::Button::with_label(tr!("Apply"));
            ok.add_css_class("suggested-action");
            let a = apply.clone();
            ok.connect_clicked(move |_| a(false));
            pick.append(&ok);
        }
        pick
    }

    /// The games they work on, and the button to lend them to another game (or take them back).
    fn games_row(
        self: &Rc<Self>,
        env: &Environment,
        p: &team::Profile,
        all: &[games::Game],
    ) -> gtk::Widget {
        let names = |list: &[String]| -> String {
            if list.is_empty() {
                return tr!("every game").to_string();
            }
            list.iter()
                .map(|s| {
                    all.iter()
                        .find(|g| &g.slug == s)
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| s.clone())
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let row = adw::ActionRow::builder()
            .title(tr!("Team of"))
            .subtitle(glib::markup_escape_text(&names(&p.games)).as_str())
            .build();
        let pick = gtk::Box::new(gtk::Orientation::Vertical, 4);
        pick.set_margin_top(8);
        pick.set_margin_bottom(8);
        pick.set_margin_start(8);
        pick.set_margin_end(8);
        let hint = gtk::Label::new(Some(tr!(
            "The games whose team they are in. None ticked: every game."
        )));
        hint.set_wrap(true);
        hint.set_max_width_chars(32);
        hint.set_xalign(0.0);
        hint.add_css_class("dim-label");
        pick.append(&hint);
        let chosen: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(p.games.clone()));
        for g in all {
            let c = gtk::CheckButton::with_label(&g.name);
            c.set_active(p.games.contains(&g.slug));
            let (me, chosen, slug, emp, env, row, all) = (
                self.clone(),
                chosen.clone(),
                g.slug.clone(),
                p.slug.clone(),
                env.name.clone(),
                row.clone(),
                all.to_vec(),
            );
            c.connect_toggled(move |c| {
                {
                    let mut v = chosen.borrow_mut();
                    v.retain(|s| s != &slug);
                    if c.is_active() {
                        v.push(slug.clone());
                    }
                }
                let list = chosen.borrow().clone();
                let label = if list.is_empty() {
                    tr!("every game").to_string()
                } else {
                    list.iter()
                        .map(|s| {
                            all.iter()
                                .find(|g| &g.slug == s)
                                .map(|g| g.name.clone())
                                .unwrap_or_else(|| s.clone())
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                row.set_subtitle(&glib::markup_escape_text(&label));
                let me = me.clone();
                run_rovibe(
                    vec![
                        "team".into(),
                        "edit".into(),
                        emp.clone(),
                        format!("--games={}", list.join(",")),
                        "--env".into(),
                        env.clone(),
                    ],
                    move |r| match r {
                        Ok(_) => me.reload(true),
                        Err(e) => (me.act.toast)(&e),
                    },
                );
            });
            pick.append(&c);
        }
        let pop = gtk::Popover::builder().child(&pick).build();
        let lend = gtk::MenuButton::builder()
            .label(tr!("Lend…"))
            .popover(&pop)
            .valign(gtk::Align::Center)
            .tooltip_text(tr!("Lend them to another game, or take them back"))
            .build();
        row.add_suffix(&lend);
        row.upcast()
    }

    /// Resolves the conversation of an employee who waits for you (`rovibe team resolve`): it is
    /// archived, the session stops and they go on their coffee break.
    fn resolve(self: &Rc<Self>, slug: &str, name: &str) {
        let Some(env) = self.env() else { return };
        let args = vec![
            "team".into(),
            "resolve".into(),
            slug.to_string(),
            "--env".into(),
            env.name,
        ];
        let (me, name) = (self.clone(), name.to_string());
        run_rovibe(args, move |r| {
            match r {
                Ok(v) if v["coffee"] == true => (me.act.toast)(&tr!(
                    "{name} goes on their coffee break",
                    name = name.as_str()
                )),
                Ok(_) => {
                    (me.act.toast)(&tr!("{name} goes to the break room", name = name.as_str()))
                }
                Err(e) => (me.act.toast)(&e),
            }
            me.reload(true);
        });
    }

    fn start(self: &Rc<Self>, req: AgentRequest) {
        let me = self.clone();
        (self.act.start)(req, Rc::new(move |_| me.reload(true)));
    }

    /// A report, as a document.
    fn read_report(self: &Rc<Self>, env: &Environment, slug: &str, file: &str) {
        let found = team::reports(env, slug)
            .ok()
            .and_then(|l| l.into_iter().find(|r| r.file == file));
        let (r, body) = match (found, team::read_report(env, slug, file)) {
            (Some(r), Ok(t)) => (r, t),
            (_, Err(e)) => return (self.act.toast)(&format!("{e:#}")),
            (None, _) => return,
        };
        let name = team::get(env, slug)
            .map(|e| e.profile.name)
            .unwrap_or_else(|_| slug.to_string());
        let day = rovibe_core::seance::day_label(&r.day, rovibe_core::i18n::language());
        let dialog = adw::Dialog::builder()
            .title(tr!("Report"))
            .content_width(840)
            .content_height(1000)
            .build();
        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let toast = self.act.toast.clone();
        header.pack_start(&crate::speak::button(
            &self.ctx,
            body.trim(),
            Rc::new(move |m: &str| toast(m)),
        ));
        header.pack_start(&crate::markdown::copy_button(&format!(
            "# {}\n\n{}",
            r.title,
            body.trim()
        )));
        dialog.connect_closed(|_| crate::speak::stop());
        view.add_top_bar(&header);
        view.set_content(Some(&crate::document::view(
            &crate::document::Head {
                title: &r.title,
                about: &format!("{name}, {}", about(&r)),
                foot: &format!("{name}, {day}"),
            },
            body.trim(),
        )));
        dialog.set_child(Some(&view));
        dialog.present(Some(&self.root));
        if let Err(e) = team::mark_report_read(env, slug, file, true) {
            (self.act.toast)(&format!("{e:#}"));
        }
        self.reload(false);
    }

    fn hire_dialog(self: &Rc<Self>) {
        self.hire_dialog_from(None);
    }

    /// Recruiting someone who starts as a clone of `slug`.
    pub fn clone_dialog(self: &Rc<Self>, slug: &str) {
        self.hire_dialog_from(Some(slug));
    }

    /// Recruiting, optionally as a clone of `from` (an employee's slug), picked again in the dialog.
    fn hire_dialog_from(self: &Rc<Self>, from: Option<&str>) {
        let Some(env) = self.env() else { return };
        let clis = self.ctx.borrow().config.agents.cli_names();
        // Everyone on the team can be cloned, whatever game they work on.
        let staff: Vec<Employee> = team::list(&env, false).unwrap_or_default();
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let who = adw::PreferencesGroup::builder()
            .description(tr!(
                "They stay: their profile, playbook, memory and reports are files in the team folder, and \
                 each mission is a fresh session that starts from them."
            ))
            .build();
        let name = adw::EntryRow::builder().title(tr!("Name")).build();
        crate::dictate::row(&name);
        who.add(&name);
        let mut sources = vec![tr!("Nobody: starts fresh").to_string()];
        sources.extend(staff.iter().map(|e| {
            tr!(
                "{name} ({n} lesson(s))",
                name = e.profile.name.as_str(),
                n = e.playbook
            )
        }));
        let clone_row = adw::ComboRow::builder()
            .title(tr!("Clone"))
            .subtitle(tr!(
                "Starts with their playbook, memory and notes, and works like them. Their reports and \
                 missions stay theirs; publish and cloud rights are not copied."
            ))
            .model(&gtk::StringList::new(
                &sources.iter().map(String::as_str).collect::<Vec<_>>(),
            ))
            .build();
        if !staff.is_empty() {
            who.add(&clone_row);
        }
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
        crate::dictate::row(&specialty);
        who.add(&specialty);
        let traits = adw::EntryRow::builder()
            .title(tr!("Character (comma-separated, optional)"))
            .build();
        crate::dictate::row(&traits);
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
        // The model: RoVibe's pick from the specialty unless you choose one (Claude Code only).
        let models = ["auto", "opus", "sonnet", "haiku"];
        let model_list = gtk::StringList::new(&[tr!("Automatic"), "Opus", "Sonnet", "Haiku"]);
        let model = adw::ComboRow::builder()
            .title(tr!("Model"))
            .model(&model_list)
            .build();
        let efforts = ["auto", "low", "medium", "high", "xhigh"];
        let effort_list = gtk::StringList::new(&[
            tr!("Automatic"),
            &effort_name(Some("low")),
            &effort_name(Some("medium")),
            &effort_name(Some("high")),
            &effort_name(Some("xhigh")),
        ]);
        let effort = adw::ComboRow::builder()
            .title(tr!("Effort"))
            .model(&effort_list)
            .build();
        let explain = {
            let (model, specialty) = (model.clone(), specialty.clone());
            move || {
                let (m, e) = team::auto_work(Some(specialty.text().as_str()));
                model.set_subtitle(&match e {
                    Some(_) => tr!(
                        "Automatic: {model}, {effort} for this specialty",
                        model = model_name(m),
                        effort = effort_name(e)
                    ),
                    None => tr!(
                        "Automatic: {model} for this specialty",
                        model = model_name(m)
                    ),
                });
            }
        };
        explain();
        specialty.connect_changed(move |_| explain());
        how.add(&model);
        how.add(&effort);
        // Picking someone to clone fills the form with how they work (still editable).
        {
            let (staff, clis) = (staff.clone(), clis.clone());
            let (cli_row, specialty, traits, model, learning, expect) = (
                cli_row.clone(),
                specialty.clone(),
                traits.clone(),
                model.clone(),
                learning.clone(),
                expect.clone(),
            );
            clone_row.connect_selected_notify(move |r| {
                let Some(e) = (r.selected() as usize)
                    .checked_sub(1)
                    .and_then(|i| staff.get(i))
                else {
                    return;
                };
                let p = &e.profile;
                if let Some(i) = clis.iter().position(|c| c == &p.cli) {
                    cli_row.set_selected(i as u32);
                }
                specialty.set_text(p.specialty.as_deref().unwrap_or(""));
                traits.set_text(&p.traits.join(", "));
                model.set_selected(
                    models
                        .iter()
                        .position(|m| Some(*m) == p.model.as_deref())
                        .unwrap_or(0) as u32,
                );
                learning.set_active(p.learning != "ask");
                if text_of(&expect).is_empty() {
                    expect.buffer().set_text(&p.expectation);
                }
            });
        }
        if let Some(i) = from.and_then(|f| staff.iter().position(|e| e.profile.slug == f)) {
            clone_row.set_selected(i as u32 + 1);
        }
        let err = error_label();
        body.append(&who);
        body.append(&expect_group);
        body.append(&how);
        body.append(&err);
        let title = if from.is_some() {
            tr!("Clone")
        } else {
            tr!("Recruit")
        };
        let (dialog, ok) = frame(title, body.upcast_ref(), tr!("Recruit"));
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
            // They join the team of the game shown (lent to others from their profile).
            if let Some(g) = me.game.borrow().clone() {
                args.extend(["--game".into(), g]);
            }
            if let Some(e) = (clone_row.selected() as usize)
                .checked_sub(1)
                .and_then(|i| staff.get(i))
            {
                args.extend(["--from".into(), e.profile.slug.clone()]);
            }
            let s = specialty.text().trim().to_string();
            if !s.is_empty() {
                args.extend(["--specialty".into(), s]);
            }
            if model.selected() > 0 {
                args.extend(["--model".into(), models[model.selected() as usize].into()]);
            }
            if effort.selected() > 0 {
                args.extend([
                    "--effort".into(),
                    efforts[effort.selected() as usize].into(),
                ]);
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
                Ok(v) => {
                    d.close();
                    (me.act.toast)(&tr!("{n} joined the team", n = n.as_str()));
                    me.reload(true);
                    if let Some(slug) = v["slug"].as_str() {
                        me.office.show_person(slug);
                    }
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
        let (task, task_frame, done_when, check_rows) = if talk {
            (None, None, None, vec![])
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
            crate::dictate::row(&dw);
            more.add(&dw);
            body.append(&more);
            // What must pass before the employee may say it is done (checks.rs).
            let checks = adw::PreferencesGroup::builder()
                .title(tr!("Before saying it is done"))
                .build();
            let default = self.ctx.borrow().config.checks.default.clone();
            let mut rows = vec![];
            for (key, title, sub) in [
                ("types", tr!("Types"), tr!("No new type errors (luau-lsp)")),
                ("lint", tr!("Lint"), tr!("No new lint errors (selene)")),
                ("build", tr!("Build"), tr!("The Rojo project builds")),
                (
                    "perf",
                    tr!("Performance"),
                    tr!("No new slow or leaking code (luauperf)"),
                ),
                (
                    "unit",
                    tr!("Logic tests"),
                    tr!("The quick tests in tests/unit pass (Lune, no Studio)"),
                ),
                (
                    "playtest",
                    tr!("Play test"),
                    tr!("A play test passed after the last change"),
                ),
                (
                    "views",
                    tr!("Screenshots"),
                    tr!("The saved views were captured after the last change"),
                ),
            ] {
                let row = adw::SwitchRow::builder()
                    .title(title)
                    .subtitle(sub)
                    .active(default.iter().any(|d| d == key))
                    .build();
                checks.add(&row);
                rows.push((key, row));
            }
            body.append(&checks);
            // Guided missions: a kind fills the text, "done when" and the checks.
            let kinds = gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .max_children_per_line(4)
                .column_spacing(6)
                .row_spacing(6)
                .build();
            let last: Rc<RefCell<(String, String)>> = Rc::default();
            let mut first: Option<gtk::ToggleButton> = None;
            for t in MISSION_KINDS.iter() {
                let b = gtk::ToggleButton::with_label(rovibe_core::i18n::tr(t.label));
                b.add_css_class("pill");
                b.set_tooltip_text(Some(rovibe_core::i18n::tr(t.hint)));
                if let Some(f) = &first {
                    b.set_group(Some(f));
                } else {
                    first = Some(b.clone());
                    b.set_active(true);
                }
                let (v, dw, last) = (v.clone(), dw.clone(), last.clone());
                let rows: Vec<(&'static str, adw::SwitchRow)> = rows.clone();
                let default = default.clone();
                b.connect_toggled(move |b| {
                    if !b.is_active() {
                        return;
                    }
                    let (text, done) = (
                        rovibe_core::i18n::tr(t.text).to_string(),
                        rovibe_core::i18n::tr(t.done).to_string(),
                    );
                    let mut l = last.borrow_mut();
                    // Only replace what a kind wrote, never what the person typed.
                    let cur = text_of(&v);
                    if cur.is_empty() || cur == l.0.trim() {
                        v.buffer().set_text(&text);
                        l.0 = text;
                    }
                    let cur = dw.text().trim().to_string();
                    if cur.is_empty() || cur == l.1 {
                        dw.set_text(&done);
                        l.1 = done;
                    }
                    for (key, row) in &rows {
                        row.set_active(match t.checks {
                            Some(c) => c.contains(key),
                            None => default.iter().any(|d| d == key),
                        });
                    }
                });
                kinds.insert(&b, -1);
            }
            let kg = adw::PreferencesGroup::builder()
                .title(tr!("Kind of mission"))
                .build();
            kg.add(&kinds);
            body.insert_child_after(&kg, Some(&group));
            (Some(v), Some(f), Some(dw), rows)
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
            let checks: Vec<String> = check_rows
                .iter()
                .filter(|(_, r)| r.is_active())
                .map(|(k, _)| k.to_string())
                .collect();
            // Same as the default: say nothing, so a later change of the default applies.
            let default = me.ctx.borrow().config.checks.default.clone();
            let checks = if !check_rows.is_empty()
                && (checks.len() != default.len() || checks.iter().any(|c| !default.contains(c)))
            {
                if checks.is_empty() {
                    vec!["none".to_string()]
                } else {
                    checks
                }
            } else {
                vec![]
            };
            let req = AgentRequest {
                game: slugs[game_row.selected() as usize].clone(),
                task: text,
                name: None,
                model: None,
                permission_mode: None,
                employee: Some(employee.clone()),
                mission: None,
                chat: false,
                open: true,
                checks,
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
