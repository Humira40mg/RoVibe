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
    let button = gtk::Button::with_label(tr!("Choose…"));
    button.set_valign(gtk::Align::Center);
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));
    let (r, c, p) = (row.clone(), chosen.clone(), parent.clone());
    button.connect_clicked(move |_| {
        let dialog = gtk::FileDialog::builder()
            .title(tr!("Choose a folder"))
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
    // A long form (Settings) scrolls instead of running off a small screen.
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&clamp)
        .build();
    view.set_content(Some(&scroll));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&ok));
    (dialog, ok)
}

pub fn add_environment(parent: &gtk::Widget, ctx: Shared, done: impl Fn() + 'static) {
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .description(tr!("An environment is where RoVibe saves your work: code, assets, worlds, backups and captures, \
                      in subfolders of one root folder. You can change each subfolder later.\n\n\
                      Pick the folder that holds (or will hold) your games, not the folder of one game: \
                      each game gets its own subfolder. A game whose folder is elsewhere can use it anyway \
                      (Add a game › Folders I already have)."))
        .build();
    let name = adw::EntryRow::builder().title(tr!("Name")).build();
    crate::dictate::row(&name);
    let (root, chosen) = folder_row(tr!("Root folder"), tr!("Not chosen"), parent);
    group.add(&name);
    group.add(&root);
    let err = error_label();
    body.append(&group);
    body.append(&err);
    let (dialog, ok) = frame(tr!("New environment"), body.upcast_ref(), tr!("Create"));
    let d = dialog.clone();
    let done = Rc::new(done);
    ok.connect_clicked(move |_| {
        let n = name.text().trim().to_string();
        let result = (|| -> anyhow::Result<()> {
            anyhow::ensure!(!n.is_empty(), tr!("give the environment a name"));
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

/// Registers every subfolder of a chosen folder as a game of the active environment.
pub fn import_games(parent: &gtk::Widget, ctx: Shared, toast: impl Fn(String) + 'static) {
    let dialog = gtk::FileDialog::builder()
        .title(tr!("Folder containing your games"))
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
            Err(e) => return toast(tr!("Cannot read {dir}: {e}", dir = dir.display(), e)),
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
        toast(tr!(
            "{added} game(s) added, {skipped} skipped",
            added,
            skipped
        ));
    });
}

/// What the "New agent" dialog asks for.
#[derive(Clone)]
pub struct AgentRequest {
    pub game: String,
    pub task: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    /// Work as this employee of the team; with a task, it becomes a new mission of theirs.
    pub employee: Option<String>,
    /// Go on with this mission of the employee.
    pub mission: Option<String>,
    /// A conversation with the employee, not a mission.
    pub chat: bool,
    /// Open the session in a tab once started.
    pub open: bool,
    /// Checks a new mission must pass before it is done (empty: the config's default).
    pub checks: Vec<String>,
}

impl AgentRequest {
    /// Arguments of `rovibe agent start`.
    pub fn args(&self) -> Vec<String> {
        let mut a = vec![
            "agent".into(),
            "start".into(),
            "--game".into(),
            self.game.clone(),
            "--task".into(),
            self.task.clone(),
        ];
        for (flag, v) in [
            ("--name", &self.name),
            ("--model", &self.model),
            ("--permission-mode", &self.permission_mode),
            ("--employee", &self.employee),
            ("--mission", &self.mission),
        ] {
            if let Some(v) = v {
                a.extend([flag.to_string(), v.clone()]);
            }
        }
        if self.chat {
            a.push("--chat".into());
        }
        if !self.checks.is_empty() {
            a.extend(["--check".into(), self.checks.join(",")]);
        }
        a
    }
}

const PERMISSION_MODES: [(&str, &str); 5] = [
    ("", tr_noop!("Claude's default")),
    ("manual", tr_noop!("Ask for everything (manual)")),
    ("acceptEdits", tr_noop!("Accept file edits")),
    ("auto", tr_noop!("Auto mode")),
    ("plan", tr_noop!("Plan first")),
];

/// Called with the result of a start: closes the dialog (`Ok`) or shows the error in it.
pub type StartDone = Rc<dyn Fn(Result<(), String>)>;

/// Starts an agent on a game. `start` receives the request and a callback that closes the dialog
/// (`Ok`) or shows the error in it (`Err`).
pub fn new_agent(
    parent: &gtk::Widget,
    ctx: Shared,
    selected: Option<String>,
    start: Rc<dyn Fn(AgentRequest, StartDone)>,
) {
    let (slugs, names): (Vec<String>, Vec<String>) = {
        let c = ctx.borrow();
        let env = c.config.default_environment().map(|e| e.name.clone());
        games::list_active(&c.db, env.as_deref())
            .unwrap_or_default()
            .into_iter()
            .map(|g| (g.slug, g.name))
            .unzip()
    };
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .description(
            tr!("The agent is a Claude Code session running in the background, in the game's code folder. \
             It keeps working when you close its tab or RoVibe."),
        )
        .build();
    let game_model = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let game_row = adw::ComboRow::builder()
        .title(tr!("Game"))
        .model(&game_model)
        .build();
    if let Some(i) = selected.and_then(|s| slugs.iter().position(|g| *g == s)) {
        game_row.set_selected(i as u32);
    }
    group.add(&game_row);
    let task_group = adw::PreferencesGroup::builder().title(tr!("Task")).build();
    let task = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .accepts_tab(false)
        .build();
    let task_scroll = gtk::ScrolledWindow::builder()
        .child(&task)
        .min_content_height(110)
        .build();
    let task_frame = gtk::Frame::builder()
        .child(&crate::dictate::frame(&task, &task_scroll))
        .build();
    task_group.add(&task_frame);
    let more = adw::PreferencesGroup::new();
    let name = adw::EntryRow::builder()
        .title(tr!("Name (optional)"))
        .build();
    crate::dictate::row(&name);
    let model = adw::EntryRow::builder()
        .title(tr!("Model (optional: sonnet, opus…)"))
        .build();
    let mode_model = gtk::StringList::new(
        &PERMISSION_MODES
            .iter()
            .map(|(_, l)| rovibe_core::i18n::tr(l))
            .collect::<Vec<_>>(),
    );
    let mode_row = adw::ComboRow::builder()
        .title(tr!("Permissions"))
        .model(&mode_model)
        .build();
    if let Some(p) = &ctx.borrow().config.agents.permission_mode {
        if let Some(i) = PERMISSION_MODES.iter().position(|(m, _)| m == p) {
            mode_row.set_selected(i as u32);
        }
    }
    more.add(&name);
    more.add(&model);
    more.add(&mode_row);
    let err = error_label();
    body.append(&group);
    body.append(&task_group);
    body.append(&more);
    body.append(&err);
    let (dialog, ok) = frame(tr!("New agent"), body.upcast_ref(), tr!("Start"));
    if slugs.is_empty() {
        err.set_text(tr!("Add a game first."));
        err.set_visible(true);
        ok.set_sensitive(false);
    }
    let d = dialog.clone();
    let task2 = task.clone();
    ok.connect_clicked(move |b| {
        let buf = task2.buffer();
        let text = buf
            .text(&buf.start_iter(), &buf.end_iter(), false)
            .trim()
            .to_string();
        if text.is_empty() {
            err.set_text(tr!("Describe the task."));
            err.set_visible(true);
            return;
        }
        let opt = |e: &adw::EntryRow| Some(e.text().trim().to_string()).filter(|s| !s.is_empty());
        let req = AgentRequest {
            game: slugs[game_row.selected() as usize].clone(),
            task: text,
            name: opt(&name),
            model: opt(&model),
            permission_mode: Some(PERMISSION_MODES[mode_row.selected() as usize].0.to_string())
                .filter(|s| !s.is_empty()),
            employee: None,
            mission: None,
            chat: false,
            open: true,
            checks: vec![],
        };
        b.set_sensitive(false);
        err.set_visible(false);
        let (d, err, b) = (d.clone(), err.clone(), b.clone());
        start(
            req,
            Rc::new(move |r| match r {
                Ok(()) => {
                    d.close();
                }
                Err(e) => {
                    err.set_text(&e);
                    err.set_visible(true);
                    b.set_sensitive(true);
                }
            }),
        );
    });
    dialog.present(Some(parent));
    task.grab_focus();
}

/// The agent command as one line: `claude [--model m] [--permission-mode p] [extra args]`.
pub fn agent_command_line(a: &rovibe_core::config::AgentSettings) -> String {
    if a.cli != "claude" {
        let mut words = vec![a.cli.clone()];
        words.extend(a.cli_args.iter().cloned());
        return crate::mcp_page::join_args(&words);
    }
    let mut words = vec!["claude".to_string()];
    if let Some(m) = &a.model {
        words.extend(["--model".into(), m.clone()]);
    }
    if let Some(p) = &a.permission_mode {
        words.extend(["--permission-mode".into(), p.clone()]);
    }
    words.extend(a.claude_args.iter().cloned());
    crate::mcp_page::join_args(&words)
}

/// Model, permission mode and the other arguments of a Claude Code command line.
pub type AgentCommand = (Option<String>, Option<String>, Vec<String>);

/// Applies an agent command line to the settings: `claude …` (model, permission mode, other arguments)
/// or another agent CLI (`codex …`, `opencode …`, a profile of `[agents.clis]`) with its arguments.
pub fn apply_agent_command(
    a: &mut rovibe_core::config::AgentSettings,
    line: &str,
) -> Result<(), String> {
    let words = crate::mcp_page::split_args(line);
    if let Some((first, rest)) = words.split_first() {
        let name = first.rsplit('/').next().unwrap_or(first);
        if name != "claude" {
            if a.profile(name).is_none() {
                return Err(tr!(
                    "The command must start with one of {v1} (or add a profile under [agents.clis] in \
                     config.toml)",
                    v1 = a.cli_names().join(", ")
                ));
            }
            a.cli = name.to_string();
            a.cli_args = rest.to_vec();
            return Ok(());
        }
    }
    let (model, mode, extra) = parse_agent_command(line)?;
    a.cli = "claude".into();
    a.model = model;
    a.permission_mode = mode;
    a.claude_args = extra;
    Ok(())
}

/// Reads a Claude Code command line back into (model, permission mode, other arguments).
pub fn parse_agent_command(line: &str) -> Result<AgentCommand, String> {
    let words = crate::mcp_page::split_args(line);
    let Some((first, rest)) = words.split_first() else {
        return Ok((None, None, vec![]));
    };
    if first != "claude" && !first.ends_with("/claude") {
        return Err(
            tr!("The command must start with claude (RoVibe adds its own options to it)").into(),
        );
    }
    let (mut model, mut mode, mut extra) = (None, None, vec![]);
    let mut it = rest.iter();
    while let Some(w) = it.next() {
        let take = |flag: &str, it: &mut std::slice::Iter<String>| -> Option<Option<String>> {
            if w == flag {
                Some(it.next().cloned())
            } else {
                w.strip_prefix(&format!("{flag}="))
                    .map(|v| Some(v.to_string()))
            }
        };
        if let Some(v) = take("--model", &mut it) {
            model = Some(v.ok_or(tr!("--model needs a value"))?);
        } else if let Some(v) = take("--permission-mode", &mut it) {
            mode = Some(v.ok_or(tr!("--permission-mode needs a value"))?);
        } else {
            extra.push(w.clone());
        }
    }
    Ok((model, mode, extra))
}

/// Settings › the window's language (`[ui] language`). Texts already on screen keep their language
/// until RoVibe restarts, so a change offers to restart at once (`restart`).
pub fn settings(
    parent: &gtk::Widget,
    ctx: Shared,
    done: impl Fn(String) + 'static,
    restart: impl Fn() + 'static,
) {
    use rovibe_core::i18n::{self, LANGUAGES};
    let current = i18n::normalize(&ctx.borrow().config.ui.language).unwrap_or("en");
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .title(tr!("Language"))
        .description(tr!(
            "The language of RoVibe's window, of the game design interview and of the document it writes. \
             Agents, the command line and the documentation stay in English."
        ))
        .build();
    let names: Vec<&str> = LANGUAGES.iter().map(|l| l.name).collect();
    let language = adw::ComboRow::builder()
        .title(tr!("Language"))
        .model(&gtk::StringList::new(&names))
        .selected(
            LANGUAGES
                .iter()
                .position(|l| l.code == current)
                .unwrap_or(0) as u32,
        )
        .build();
    group.add(&language);
    // How many may hold each lock at once (also on the Studio & locks page).
    use rovibe_core::locks::Resource;
    let locks_group = adw::PreferencesGroup::builder()
        .title(tr!("Locks"))
        .description(tr!(
            "With more than one, several agents work in Studio at the same time, each in its own Studio \
             window; two never open the same world. Agents already running follow it at their next lock."
        ))
        .build();
    let at_once = [Resource::Studio, Resource::Gpu].map(|res| {
        let row = crate::studio_page::holders_row(res, ctx.borrow().lock_holders(res));
        locks_group.add(&row);
        row
    });
    let err = error_label();
    let (speech_group, aloud, speed) = speech_settings(&ctx, &err);
    let (mic_group, mic_row, mic_names) = dictation_settings(&ctx);
    body.append(&group);
    body.append(&locks_group);
    body.append(&speech_group);
    body.append(&mic_group);
    body.append(&err);
    let (dialog, ok) = frame(tr!("Settings"), body.upcast_ref(), tr!("Save"));
    let d = dialog.clone();
    let parent2 = parent.clone();
    let restart = Rc::new(restart);
    ok.connect_clicked(move |_| {
        let code = LANGUAGES[(language.selected() as usize).min(LANGUAGES.len() - 1)].code;
        let r = {
            let mut c = ctx.borrow_mut();
            c.config.ui.language = code.to_string();
            for (res, row) in [Resource::Studio, Resource::Gpu].into_iter().zip(&at_once) {
                c.config.locks.set_holders(res, row.value() as u32);
            }
            c.config.speech.auto_read = aloud.is_active();
            c.config.speech.speed = (speed.value() * 100.0).round() as f32 / 100.0;
            c.config.voice.microphone = mic_names
                .get(mic_row.selected() as usize)
                .cloned()
                .unwrap_or_default();
            c.save_config()
        };
        if let Err(e) = r {
            err.set_text(&format!("{e:#}"));
            err.set_visible(true);
            return;
        }
        d.close();
        if code == current {
            done(tr!("Settings saved").into());
            return;
        }
        // From here on, new texts (this question included) come in the chosen language.
        i18n::set_language(code);
        let ask = adw::AlertDialog::new(
            Some(tr!("Restart RoVibe now?")),
            Some(tr!(
                "The window shows the new language after a restart. Agents keep running in the \
                 background; open shells are closed."
            )),
        );
        ask.add_response("later", tr!("Later"));
        ask.add_response("restart", tr!("Restart now"));
        ask.set_response_appearance("restart", adw::ResponseAppearance::Suggested);
        ask.set_default_response(Some("restart"));
        let restart = restart.clone();
        ask.connect_response(None, move |_, r| {
            if r == "restart" {
                restart();
            }
        });
        ask.present(Some(&parent2));
    });
    dialog.present(Some(parent));
}

/// The "Reading aloud" group of the settings: what reads, install or try the voice, read by themselves,
/// speed. Messages (installation steps, errors) go to `say`.
/// Settings › Dictation: which microphone records (`[voice] microphone`). The names go with the rows;
/// the first, empty, is the system's default input.
fn dictation_settings(ctx: &Shared) -> (adw::PreferencesGroup, adw::ComboRow, Vec<String>) {
    use rovibe_core::voice;
    let group = adw::PreferencesGroup::builder()
        .title(tr!("Dictation"))
        .description(tr!(
            "Hold Space in a text field, or press its microphone, to dictate (whisper.cpp on this computer, \
             docs/VOICE.md). If nothing is ever heard, the microphone is probably muted or not the one you speak into."
        ))
        .build();
    let current = ctx.borrow().config.voice.microphone.trim().to_string();
    let mics = voice::microphones();
    let default = match voice::default_microphone() {
        Some(d) => tr!("The system's default ({name})", name = d),
        None => tr!("The system's default").to_string(),
    };
    let mut labels = vec![default];
    let mut names = vec![String::new()];
    for m in &mics {
        labels.push(m.description.clone());
        names.push(m.name.clone());
    }
    if !current.is_empty() && !names.contains(&current) {
        labels.push(tr!("{name} (not connected)", name = current.as_str()));
        names.push(current.clone());
    }
    let row = adw::ComboRow::builder()
        .title(tr!("Microphone"))
        .model(&gtk::StringList::new(
            &labels.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
        .selected(names.iter().position(|n| *n == current).unwrap_or(0) as u32)
        .build();
    if mics.is_empty() {
        row.set_subtitle(tr!(
            "The list comes from PipeWire or PulseAudio (pactl), not found here"
        ));
    }
    group.add(&row);
    (group, row, names)
}

fn speech_settings(
    ctx: &Shared,
    say: &gtk::Label,
) -> (adw::PreferencesGroup, adw::SwitchRow, adw::SpinRow) {
    use rovibe_core::speech;
    let group = adw::PreferencesGroup::builder()
        .title(tr!("Reading aloud"))
        .description(tr!(
            "Employees' replies read with a small voice that runs on this computer (Piper), the same \
             for everyone who installs RoVibe. In a chat, the speaker button reads a reply."
        ))
        .build();
    let status = adw::ActionRow::builder().title(tr!("Voice")).build();
    let install = gtk::Button::with_label(tr!("Install"));
    install.set_valign(gtk::Align::Center);
    install.add_css_class("suggested-action");
    let try_it = gtk::Button::with_label(tr!("Try"));
    try_it.set_valign(gtk::Align::Center);
    status.add_suffix(&install);
    status.add_suffix(&try_it);
    group.add(&status);
    let show: Rc<dyn Fn()> = {
        let (ctx, status, install) = (ctx.clone(), status.clone(), install.clone());
        Rc::new(move || {
            let c = {
                let c = ctx.borrow();
                speech::check(&c.config.speech, &c.paths, rovibe_core::i18n::language())
            };
            let sub = match c.speaks_with.as_deref() {
                Some("piper") => tr!("Piper, voice {voice}", voice = c.voice.as_str()),
                Some("espeak") => {
                    tr!("espeak-ng (robotic): install Piper for a natural voice").to_string()
                }
                Some(_) => tr!("Your own command ([speech] command)").to_string(),
                None => tr!("Not installed").to_string(),
            };
            status.set_subtitle(&sub);
            install.set_visible(c.can_set_up && matches!(c.engine.as_str(), "auto" | "piper"));
        })
    };
    show();
    let told: Rc<dyn Fn(&str)> = {
        let (say, show) = (say.clone(), show.clone());
        Rc::new(move |m: &str| {
            say.set_text(m);
            say.set_visible(!m.is_empty());
            show();
        })
    };
    {
        let (ctx, told) = (ctx.clone(), told.clone());
        install.connect_clicked(move |b| {
            b.set_sensitive(false);
            let b = b.clone();
            let told2 = told.clone();
            let told: Rc<dyn Fn(&str)> = Rc::new(move |m: &str| {
                told2(m);
                b.set_sensitive(true);
            });
            crate::speak::install(
                ctx.clone(),
                told,
                Some(tr!("Hello! This is how I will read my replies to you.").to_string()),
            );
        });
    }
    {
        let (ctx, told) = (ctx.clone(), told.clone());
        try_it.connect_clicked(move |b| {
            let hello = tr!("Hello! This is how I will read my replies to you.");
            if !crate::speak::ready(&ctx) {
                crate::speak::offer_setup(
                    b.upcast_ref(),
                    ctx.clone(),
                    told.clone(),
                    Some(hello.into()),
                );
            } else if let Err(e) = crate::speak::say(&ctx, hello, told.clone()) {
                told(&e);
            }
        });
    }
    let s = ctx.borrow().config.speech.clone();
    let aloud = adw::SwitchRow::builder()
        .title(tr!("Read replies by themselves"))
        .subtitle(tr!(
            "While an employee's chat is open, their new replies are read aloud."
        ))
        .active(s.auto_read)
        .build();
    group.add(&aloud);
    let speed = adw::SpinRow::with_range(0.5, 2.0, 0.05);
    speed.set_title(tr!("Speed"));
    speed.set_digits(2);
    speed.set_value(f64::from(s.speed).clamp(0.5, 2.0));
    group.add(&speed);
    (group, aloud, speed)
}

/// Settings of new agents: start at once or with the form, the command, the first message.
pub fn agent_settings(parent: &gtk::Widget, ctx: Shared, done: impl Fn(String) + 'static) {
    let a = ctx.borrow().config.agents.clone();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let group = adw::PreferencesGroup::builder()
        .description(
            tr!("Set once how agents start. “+ Agent” (Ctrl+Shift+A) then starts one on the selected game right \
             away; you give it its task in its session."),
        )
        .build();
    let quick = adw::SwitchRow::builder()
        .title(tr!("Start directly"))
        .subtitle(tr!(
            "Off: “+ Agent” opens the form (task, model, permissions) each time"
        ))
        .active(a.quick_start)
        .build();
    let command = adw::EntryRow::builder()
        .title(tr!("Command"))
        .text(agent_command_line(&a))
        .build();
    let prompt = adw::EntryRow::builder()
        .title(tr!("First message to an agent started without a task"))
        .text(a.start_prompt())
        .build();
    crate::dictate::row(&prompt);
    let archive = adw::SpinRow::builder()
        .title(tr!("Archive idle agents after (hours)"))
        .subtitle(tr!("Finished or stopped, nothing new since: they move to “Archived” under their game. 0: never"))
        .adjustment(&gtk::Adjustment::new(
            f64::from(a.archive_after_h),
            0.0,
            24.0 * 30.0,
            1.0,
            24.0,
            0.0,
        ))
        .build();
    group.add(&quick);
    group.add(&command);
    group.add(&prompt);
    group.add(&archive);
    let hint = gtk::Label::new(Some(tr!(
        "For example claude --model opus --permission-mode acceptEdits. RoVibe adds its own options \
         (background session, its hooks and MCP servers, the game's brief). Permission modes: manual, \
         acceptEdits, auto, plan. Other agent CLIs work too, in a tmux session: codex, opencode (e.g. \
         codex --model gpt-5), with RoVibe's MCP tools and the brief in their first message, but no live \
         status or asset guard (docs/AGENT_CLIS.md)."
    )));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");
    let err = error_label();
    body.append(&group);
    body.append(&hint);
    body.append(&err);
    let (dialog, ok) = frame(tr!("Agent settings"), body.upcast_ref(), tr!("Save"));
    let d = dialog.clone();
    ok.connect_clicked(move |_| {
        let mut agents = ctx.borrow().config.agents.clone();
        if let Err(e) = apply_agent_command(&mut agents, command.text().as_str()) {
            err.set_text(&e);
            err.set_visible(true);
            return;
        }
        let text = prompt.text().trim().to_string();
        let r = {
            let mut c = ctx.borrow_mut();
            c.config.agents = agents;
            let s = &mut c.config.agents;
            s.quick_start = quick.is_active();
            s.archive_after_h = archive.value().round().max(0.0) as u32;
            s.start_prompt = (!text.is_empty()
                && text != rovibe_core::config::DEFAULT_START_PROMPT)
                .then_some(text);
            c.save_config()
        };
        match r {
            Ok(()) => {
                d.close();
                done(tr!("Agent settings saved").into());
            }
            Err(e) => {
                err.set_text(&format!("{e:#}"));
                err.set_visible(true);
            }
        }
    });
    dialog.present(Some(parent));
}

#[cfg(test)]
mod agent_command_tests {
    use super::*;

    #[test]
    fn other_clis_in_the_command() {
        let mut a = rovibe_core::config::AgentSettings::default();
        apply_agent_command(&mut a, "codex --model gpt-5 -a on-request").unwrap();
        assert_eq!(
            (a.cli.as_str(), a.cli_args.clone()),
            (
                "codex",
                vec![
                    "--model".to_string(),
                    "gpt-5".into(),
                    "-a".into(),
                    "on-request".into()
                ]
            )
        );
        assert_eq!(agent_command_line(&a), "codex --model gpt-5 -a on-request");
        assert!(apply_agent_command(&mut a, "aider").is_err());
        apply_agent_command(&mut a, "claude --model opus").unwrap();
        assert_eq!(
            (a.cli.as_str(), a.model.as_deref()),
            ("claude", Some("opus"))
        );
    }

    #[test]
    fn command_line_round_trip() {
        let (m, p, x) =
            parse_agent_command("claude --model opus --permission-mode=auto --verbose").unwrap();
        assert_eq!(m.as_deref(), Some("opus"));
        assert_eq!(p.as_deref(), Some("auto"));
        assert_eq!(x, vec!["--verbose"]);
        let a = rovibe_core::config::AgentSettings {
            model: m,
            permission_mode: p,
            claude_args: x,
            ..Default::default()
        };
        assert_eq!(
            agent_command_line(&a),
            "claude --model opus --permission-mode auto --verbose"
        );
        assert!(parse_agent_command("bash -c x").is_err());
        assert_eq!(parse_agent_command("").unwrap(), (None, None, vec![]));
    }
}
