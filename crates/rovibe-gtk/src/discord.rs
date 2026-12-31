//! Menu › Discord bot…: the bot token, your Discord user id, on/off (docs/DISCORD.md).

use adw::prelude::*;
use rovibe_core::orchestrator;
use rovibe_core::secrets::{self, Store};

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

const KEY: &str = "discord-bot";

thread_local! {
    /// The bot this window started (`rovibe discord run --window <pid>`).
    static BOT: std::cell::RefCell<Option<std::process::Child>> = const { std::cell::RefCell::new(None) };
}

/// Starts the bot when it is turned on and set up. It runs while the window is open: it stops when
/// the window closes (`stop`), and with the window's process however it ends.
pub fn start_if_enabled(ctx: &Shared) {
    let (on, paths) = {
        let c = ctx.borrow();
        (
            c.config.discord.enabled && !c.config.discord.owner_id.trim().is_empty(),
            c.paths.clone(),
        )
    };
    if !on || secrets::get(&paths, KEY).ok().flatten().is_none() {
        return;
    }
    let log = std::fs::create_dir_all(paths.logs_dir())
        .and_then(|_| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(paths.logs_dir().join("discord.log"))
        })
        .ok();
    let mut c = std::process::Command::new(crate::studio_page::rovibe_bin());
    c.args([
        "discord",
        "run",
        "--window",
        &std::process::id().to_string(),
    ])
    // `/publish` comes through this pipe: only this window can publish, and only its own bot can ask it.
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped());
    if let Some(f) = log {
        c.stderr(f);
    }
    // SAFETY: die_with_parent only calls prctl.
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(orchestrator::die_with_parent);
    }
    match c.spawn() {
        Ok(mut child) => {
            if let (Some(i), Some(o)) = (child.stdin.take(), child.stdout.take()) {
                std::thread::spawn(move || listen(o, i));
            }
            BOT.with(|b| *b.borrow_mut() = Some(child));
        }
        Err(e) => eprintln!("rovibe-app: Discord bot: {e}"),
    }
}

/// Answers what the bot asks (one JSON object per line, each with an `id` the answer repeats), until it
/// ends. A check can take a minute: each one runs on its own thread.
fn listen(from: std::process::ChildStdout, to: std::process::ChildStdin) {
    use std::io::{BufRead, Write};
    use std::sync::{Arc, Mutex};
    let to = Arc::new(Mutex::new(to));
    let checks = Arc::new(crate::publish::Checks::default());
    for line in std::io::BufReader::new(from).lines() {
        let Ok(line) = line else { return };
        let Ok(ask) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let (to, checks) = (to.clone(), checks.clone());
        std::thread::spawn(move || {
            let mut a = crate::publish::answer_bot(&checks, &ask);
            if let (Some("publish"), Some(name), Some(v)) = (
                ask["do"].as_str(),
                a["name"].as_str(),
                a["version"].as_i64(),
            ) {
                rovibe_core::agents::desktop_notify(
                    "RoVibe",
                    &tr!("« {name} » published: version {version}", name, version = v),
                );
            }
            a["id"] = ask["id"].clone();
            let mut to = to.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(to, "{a}");
            let _ = to.flush();
        });
    }
}

/// Stops the bot this window started.
pub fn stop() {
    BOT.with(|b| {
        if let Some(mut child) = b.borrow_mut().take() {
            // SIGTERM: its orchestrator turn ends with it.
            // SAFETY: plain kill(2) on our own child.
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    });
}

/// Stops and starts the bot again (after its settings changed).
pub fn restart(ctx: &Shared) {
    stop();
    start_if_enabled(ctx);
}

/// What the bot is doing, in one line.
fn status_line(ctx: &Shared) -> String {
    let (on, paths) = {
        let c = ctx.borrow();
        (c.config.discord.enabled, c.paths.clone())
    };
    match orchestrator::running_bot(&paths) {
        Some(b) if b.connected => tr!(
            "Running while RoVibe is open, connected{v1}{v2}",
            v1 = b.bot_name.map(|n| tr!(" as {n}", n)).unwrap_or_default(),
            v2 = if b.busy {
                tr!(" · the orchestrator is answering")
            } else {
                ""
            }
        ),
        Some(b) => tr!(
            "Running, not connected{v1}",
            v1 = b.error.map(|e| format!(": {e}")).unwrap_or_default()
        ),
        None if !on => tr!("Off").into(),
        None => match orchestrator::read_status(&paths).and_then(|b| b.error) {
            Some(e) => tr!("Stopped: {e}", e),
            None => tr!("Stopped").into(),
        },
    }
}

pub fn settings(parent: &gtk::Widget, ctx: Shared, toast: impl Fn(String) + 'static) {
    let toast = std::rc::Rc::new(toast);
    let (cfg, paths) = {
        let c = ctx.borrow();
        (c.config.discord.clone(), c.paths.clone())
    };
    let current = secrets::get(&paths, KEY).ok().flatten();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 18);

    let intro = gtk::Label::new(Some(tr!(
        "Talk to RoVibe from anywhere through a Discord bot of your own: an orchestrator answers, starts \
         agents on your games, gives them their next tasks and tells you when they finish. The bot only \
         connects out to Discord (no port to open) and answers you alone.\n\n\
         1. discord.com/developers › New Application › Bot › Reset Token: copy the token. On the same \
         page, turn on Message Content Intent (so it answers every message you write in a server).\n\
         2. OAuth2 › URL Generator: scopes “bot” and “applications.commands”, permissions Send Messages and \
         Read Message History; open the link and add the bot to a server you are in (your own is fine).\n\
         3. In Discord: Settings › Advanced › Developer Mode, then right-click your name › Copy User ID.\n\
         Then write anything to the bot, or type / for its commands."
    )));
    intro.set_wrap(true);
    intro.set_xalign(0.0);
    intro.add_css_class("dim-label");
    body.append(&intro);

    let group = adw::PreferencesGroup::new();
    let token_state = adw::ActionRow::builder()
        .title(tr!("Bot token"))
        .subtitle(match &current {
            Some((k, Store::Env)) => {
                tr!(
                    "{v1} · from ROVIBE_KEY_DISCORD_BOT",
                    v1 = secrets::masked(k)
                )
            }
            Some((k, Store::SecretService)) => {
                tr!(
                    "{v1} · saved in the desktop keyring",
                    v1 = secrets::masked(k)
                )
            }
            Some((k, Store::File)) => {
                tr!("{v1} · saved in a private file", v1 = secrets::masked(k))
            }
            None => tr!("Not set").into(),
        })
        .build();
    let token = adw::PasswordEntryRow::builder()
        .title(if current.is_some() {
            tr!("Replace the token")
        } else {
            tr!("Paste the bot token")
        })
        .build();
    let owner = adw::EntryRow::builder()
        .title(tr!("Your Discord user id (only you can use the bot)"))
        .text(&cfg.owner_id)
        .build();
    let events = adw::ComboRow::builder()
        .title(tr!("When an agent finishes, waits or fails"))
        .subtitle(tr!("The orchestrator can also give it its next task"))
        .model(&gtk::StringList::new(&[
            tr!("Orchestrator reports"),
            tr!("Plain message"),
            tr!("Nothing"),
        ]))
        .selected(match cfg.events.as_str() {
            "notify" => 1,
            "off" => 2,
            _ => 0,
        })
        .build();
    let enabled = adw::SwitchRow::builder()
        .title(tr!("Run the bot"))
        .subtitle(tr!(
            "While RoVibe is open: it starts with the window and stops when you close it"
        ))
        .active(cfg.enabled)
        .build();
    group.add(&token_state);
    group.add(&token);
    group.add(&owner);
    group.add(&events);
    group.add(&enabled);
    body.append(&group);

    let state_group = adw::PreferencesGroup::new();
    let state = adw::ActionRow::builder()
        .title(tr!("Bot"))
        .subtitle(status_line(&ctx))
        .build();
    let test = gtk::Button::with_label(tr!("Send me a test"));
    test.add_css_class("flat");
    test.set_valign(gtk::Align::Center);
    test.set_tooltip_text(Some(tr!(
        "The bot sends you a direct message: checks the token, your id and the shared server"
    )));
    state.add_suffix(&test);
    state_group.add(&state);
    body.append(&state_group);

    let hint = gtk::Label::new(Some(tr!(
        "Agents started from Discord use “Agent settings…” (their permission mode too: nobody is at the \
         computer to answer a permission prompt, so acceptEdits or auto keep them going). In Discord, any \
         message goes to the orchestrator; type / for the commands: /agents, /talk (straight to one agent), \
         /mission, /publish, /stats… and /help."
    )));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    hint.add_css_class("caption");
    body.append(&hint);

    let err = gtk::Label::new(None);
    err.add_css_class("error");
    err.set_wrap(true);
    err.set_visible(false);
    body.append(&err);

    {
        let (t, state, ctx) = (toast.clone(), state.clone(), ctx.clone());
        test.connect_clicked(move |b| {
            b.set_sensitive(false);
            let (t, b, state, ctx) = (t.clone(), b.clone(), state.clone(), ctx.clone());
            run_rovibe(vec!["discord".into(), "test".into()], move |r| {
                b.set_sensitive(true);
                state.set_subtitle(&status_line(&ctx));
                match r {
                    Ok(_) => (*t)(tr!("Test sent: check your direct messages on Discord").into()),
                    Err(e) => (*t)(tr!("Discord: {e}", e)),
                }
            });
        });
    }

    let dialog = adw::Dialog::builder()
        .title(tr!("Discord bot"))
        .content_width(560)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label(tr!("Save"));
    ok.add_css_class("suggested-action");
    header.pack_end(&ok);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    let scroll = gtk::ScrolledWindow::builder()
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
        .build();
    view.set_content(Some(&scroll));
    dialog.set_child(Some(&view));
    dialog.set_default_widget(Some(&ok));

    let d = dialog.clone();
    ok.connect_clicked(move |_| {
        let fail = |m: String| {
            err.set_text(&m);
            err.set_visible(true);
        };
        let typed = token.text().trim().to_string();
        if !typed.is_empty() {
            if let Err(e) = secrets::set(&paths, KEY, &typed) {
                return fail(format!("{e:#}"));
            }
        }
        let has_token = !typed.is_empty() || current.is_some();
        let owner_id = owner.text().trim().to_string();
        let on = enabled.is_active();
        if on && !has_token {
            return fail(tr!("Paste the bot token first.").into());
        }
        if on && owner_id.is_empty() {
            return fail(tr!("Your Discord user id is needed: the bot answers only you.").into());
        }
        let r = {
            let mut c = ctx.borrow_mut();
            let mut s = c.config.discord.clone();
            s.owner_id = owner_id;
            s.enabled = on;
            s.events = ["orchestrator", "notify", "off"][events.selected().min(2) as usize].into();
            let before = std::mem::replace(&mut c.config.discord, s);
            let r = c.save_config();
            if r.is_err() {
                c.config.discord = before;
            }
            r
        };
        if let Err(e) = r {
            return fail(format!("{e:#}"));
        }
        d.close();
        // The bot reads its settings when it starts: start it again with the new ones.
        restart(&ctx);
        (*toast)(
            if on {
                tr!("Discord bot running while RoVibe is open: write to it on Discord")
            } else {
                tr!("Discord bot off")
            }
            .into(),
        );
    });
    dialog.present(Some(parent));
}
