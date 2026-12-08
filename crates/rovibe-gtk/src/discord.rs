//! Menu › Discord bot…: the bot token, your Discord user id, on/off (docs/DISCORD.md).

use adw::prelude::*;
use rovibe_core::orchestrator;
use rovibe_core::secrets::{self, Store};

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

const KEY: &str = "discord-bot";

/// What the bot is doing, in one line.
fn status_line(ctx: &Shared) -> String {
    let paths = ctx.borrow().paths.clone();
    let service = orchestrator::service_state();
    let bot = orchestrator::read_status(&paths);
    match (service.as_str(), bot) {
        ("not installed", _) => "Off".into(),
        ("active", Some(b)) if b.connected => format!(
            "Running, connected{}{}",
            b.bot_name.map(|n| format!(" as {n}")).unwrap_or_default(),
            if b.busy {
                " · the orchestrator is answering"
            } else {
                ""
            }
        ),
        ("active", Some(b)) => format!(
            "Running, not connected{}",
            b.error.map(|e| format!(": {e}")).unwrap_or_default()
        ),
        ("active", None) => "Starting…".into(),
        (s, Some(b)) if b.error.is_some() => {
            format!("Stopped ({s}): {}", b.error.unwrap_or_default())
        }
        (s, _) => format!("Stopped ({s})"),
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

    let intro = gtk::Label::new(Some(
        "Talk to RoVibe from anywhere through a Discord bot of your own: an orchestrator answers, starts \
         agents on your games, gives them their next tasks and tells you when they finish. The bot only \
         connects out to Discord (no port to open) and answers you alone.\n\n\
         1. discord.com/developers › New Application › Bot › Reset Token: copy the token.\n\
         2. OAuth2 › URL Generator: scope “bot”, permissions Send Messages and Read Message History; \
         open the link and add the bot to a server you are in (your own is fine).\n\
         3. In Discord: Settings › Advanced › Developer Mode, then right-click your name › Copy User ID.\n\
         Then write to the bot in a direct message.",
    ));
    intro.set_wrap(true);
    intro.set_xalign(0.0);
    intro.add_css_class("dim-label");
    body.append(&intro);

    let group = adw::PreferencesGroup::new();
    let token_state = adw::ActionRow::builder()
        .title("Bot token")
        .subtitle(match &current {
            Some((k, Store::Env)) => {
                format!("{} · from ROVIBE_KEY_DISCORD_BOT", secrets::masked(k))
            }
            Some((k, Store::SecretService)) => {
                format!("{} · saved in the desktop keyring", secrets::masked(k))
            }
            Some((k, Store::File)) => format!("{} · saved in a private file", secrets::masked(k)),
            None => "Not set".into(),
        })
        .build();
    let token = adw::PasswordEntryRow::builder()
        .title(if current.is_some() {
            "Replace the token"
        } else {
            "Paste the bot token"
        })
        .build();
    let owner = adw::EntryRow::builder()
        .title("Your Discord user id (only you can use the bot)")
        .text(&cfg.owner_id)
        .build();
    let events = adw::ComboRow::builder()
        .title("When an agent finishes, waits or fails")
        .subtitle("The orchestrator can also give it its next task")
        .model(&gtk::StringList::new(&[
            "Orchestrator reports",
            "Plain message",
            "Nothing",
        ]))
        .selected(match cfg.events.as_str() {
            "notify" => 1,
            "off" => 2,
            _ => 0,
        })
        .build();
    let enabled = adw::SwitchRow::builder()
        .title("Run the bot")
        .subtitle("Keeps running when RoVibe is closed and starts with your session (systemd user service)")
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
        .title("Bot")
        .subtitle(status_line(&ctx))
        .build();
    let test = gtk::Button::with_label("Send me a test");
    test.add_css_class("flat");
    test.set_valign(gtk::Align::Center);
    test.set_tooltip_text(Some(
        "The bot sends you a direct message: checks the token, your id and the shared server",
    ));
    state.add_suffix(&test);
    state_group.add(&state);
    body.append(&state_group);

    let hint = gtk::Label::new(Some(
        "Agents started from Discord use “Agent settings…” (their permission mode too: nobody is at the \
         computer to answer a permission prompt, so acceptEdits or auto keep them going). In Discord: \
         !agents lists them, !stop stops an answer, !new starts a new conversation.",
    ));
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
                    Ok(_) => (*t)("Test sent: check your direct messages on Discord".into()),
                    Err(e) => (*t)(format!("Discord: {e}")),
                }
            });
        });
    }

    let dialog = adw::Dialog::builder()
        .title("Discord bot")
        .content_width(560)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label("Save");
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
            return fail("Paste the bot token first.".into());
        }
        if on && owner_id.is_empty() {
            return fail("Your Discord user id is needed: the bot answers only you.".into());
        }
        let was_on = ctx.borrow().config.discord.enabled;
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
        // (Re)start after any change while on: the bot reads its settings when it starts.
        if on || was_on || orchestrator::service_state() != "not installed" {
            let t = toast.clone();
            let verb = if on { "enable" } else { "disable" };
            run_rovibe(vec!["discord".into(), verb.into()], move |r| match r {
                Ok(_) if on => (*t)("Discord bot running: write to it on Discord".into()),
                Ok(_) => (*t)("Discord bot stopped".into()),
                Err(e) => (*t)(format!("Discord bot: {e}")),
            });
        } else {
            (*toast)("Discord settings saved".into());
        }
    });
    dialog.present(Some(parent));
}
