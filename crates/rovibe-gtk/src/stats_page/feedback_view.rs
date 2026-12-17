//! The Stats page's Feedback view: what players told the games (feedback.rs), sorted by agents, with
//! replies and rewards. What players wrote can stay hidden behind the agents' summaries.

use std::rc::Rc;

use adw::prelude::*;
use rovibe_core::feedback::{self, Feedback};
use rovibe_core::games::Game;
use rovibe_core::i18n::tr as tr_text;

use super::{StatsPage, local};
use crate::studio_page::run_rovibe;

/// The filters of the view: (status key, label).
const FILTERS: [(&str, &str); 7] = [
    ("open", tr_noop!("To answer")),
    ("new", tr_noop!("New")),
    ("drafts", tr_noop!("Drafts to approve")),
    ("untriaged", tr_noop!("Not sorted yet")),
    ("replied", tr_noop!("Replied")),
    ("ignored", tr_noop!("Ignored")),
    ("all", tr_noop!("All")),
];
const KINDS: [(&str, &str); 5] = [
    ("", tr_noop!("All kinds")),
    ("bug", tr_noop!("Bugs")),
    ("suggestion", tr_noop!("Suggestions")),
    ("praise", tr_noop!("Praise")),
    ("other", tr_noop!("Other")),
];

fn kind_label(kind: &str) -> String {
    match kind {
        "bug" => tr!("Bug"),
        "suggestion" => tr!("Suggestion"),
        "praise" => tr!("Praise"),
        _ => tr!("Other"),
    }
    .to_string()
}

fn status_label(f: &Feedback) -> String {
    match f.status.as_str() {
        "new" => tr!("new").to_string(),
        "read" => tr!("read").to_string(),
        "replied" => tr!("replied").to_string(),
        _ => tr!("ignored").to_string(),
    }
}

fn reward_text(name: &str, amount: f64) -> String {
    let n = if amount.fract() == 0.0 {
        format!("{}", amount as i64)
    } else {
        format!("{amount}")
    };
    format!("+{n} {name}")
}

fn who(by: Option<&str>) -> String {
    match by {
        None | Some("user") => tr!("you").to_string(),
        Some(b) => b.strip_prefix("agent:").unwrap_or(b).to_string(),
    }
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

impl StatsPage {
    /// The view switch's label: how many feedbacks wait.
    pub(super) fn update_feedback_badge(&self) {
        let c = feedback::counts(&self.ctx.borrow().db, None).unwrap_or_default();
        self.feedback_btn.set_label(&if c.open > 0 {
            tr!("Feedback ({n})", n = c.open).to_string()
        } else {
            tr!("Feedback").to_string()
        });
        self.feedback_seen.set(c.total);
    }

    /// After a read of the live stats: rebuilds the view when new feedback came.
    pub(super) fn feedback_arrived(self: &Rc<Self>) {
        let before = self.feedback_seen.get();
        self.update_feedback_badge();
        if self.feedback_view.get() && self.feedback_seen.get() != before {
            self.reload();
        }
    }

    pub(super) fn show_feedback(self: &Rc<Self>, g: Option<&Game>) {
        self.status.set_text("");
        self.status.set_tooltip_text(None);
        let filter = self.feedback_filter.borrow().clone();
        let kind = self.feedback_kind.borrow().clone();
        let (list, counts, rewards, hide, drafts) = {
            let ctx = self.ctx.borrow();
            let list = feedback::list(
                &ctx.db,
                &feedback::Filter {
                    game_id: g.map(|g| g.id),
                    status: Some(filter.clone()),
                    kind: (!kind.is_empty()).then(|| kind.clone()),
                    limit: 200,
                },
            )
            .unwrap_or_default();
            (
                list,
                feedback::counts(&ctx.db, g.map(|g| g.id)).unwrap_or_default(),
                g.map(|g| feedback::rewards(&ctx.db, g.id).unwrap_or_default())
                    .unwrap_or_default(),
                ctx.config.stats.feedback_hide_text,
                ctx.config.stats.feedback_agent_replies == "draft",
            )
        };
        let lang = rovibe_core::gdd::language_name(rovibe_core::i18n::language());

        // Head: counts, filters, the agent.
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(Some(tr!("Players' feedback")));
        title.add_css_class("title-3");
        head.append(&title);
        let summary = label(
            &tr!(
                "{new} new · {open} to answer · {drafts} drafts to approve",
                new = counts.new,
                open = counts.open,
                drafts = counts.drafts
            ),
            &["dim-label"],
        );
        summary.set_hexpand(true);
        head.append(&summary);
        let ask = gtk::Button::with_label(tr!("Ask an agent to handle it…"));
        ask.add_css_class("suggested-action");
        ask.set_tooltip_text(Some(tr!(
            "Starts an agent that reads the feedback for you: it writes a neutral summary of each one, sorts \
             them, replies to the players and decides on rewards, then tells you what matters (bugs first)."
        )));
        match g {
            Some(g) => {
                let me = self.clone();
                let slug = g.slug.clone();
                ask.connect_clicked(move |_| {
                    (me.ask_agent)(slug.clone(), feedback::agent_task(lang, drafts))
                });
            }
            None => {
                ask.set_sensitive(false);
                ask.set_tooltip_text(Some(tr!("Choose a game first")));
            }
        }
        head.append(&ask);
        self.body.append(&head);

        // Settings and filters.
        let opts = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let names: Vec<String> = FILTERS.iter().map(|f| tr_text(f.1).to_string()).collect();
        let fdd =
            gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
        fdd.set_selected(FILTERS.iter().position(|f| f.0 == filter).unwrap_or(0) as u32);
        {
            let me = self.clone();
            fdd.connect_selected_notify(move |d| {
                let k = FILTERS[(d.selected() as usize).min(FILTERS.len() - 1)].0;
                me.feedback_filter.replace(k.to_string());
                me.reload();
            });
        }
        opts.append(&fdd);
        let names: Vec<String> = KINDS.iter().map(|k| tr_text(k.1).to_string()).collect();
        let kdd =
            gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
        kdd.set_selected(KINDS.iter().position(|k| k.0 == kind).unwrap_or(0) as u32);
        {
            let me = self.clone();
            kdd.connect_selected_notify(move |d| {
                let k = KINDS[(d.selected() as usize).min(KINDS.len() - 1)].0;
                me.feedback_kind.replace(k.to_string());
                me.reload();
            });
        }
        opts.append(&kdd);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        opts.append(&spacer);
        let show = gtk::Label::new(Some(tr!("Show what players wrote")));
        show.add_css_class("dim-label");
        let sw = gtk::Switch::new();
        sw.set_valign(gtk::Align::Center);
        sw.set_active(!hide);
        sw.set_tooltip_text(Some(tr!(
            "Off: you read the agents' neutral summaries instead of the players' own words (one click shows them)"
        )));
        {
            let me = self.clone();
            sw.connect_active_notify(move |s| {
                let r = {
                    let mut ctx = me.ctx.borrow_mut();
                    ctx.config.stats.feedback_hide_text = !s.is_active();
                    ctx.save_config()
                };
                if let Err(e) = r {
                    (me.toast)(&format!("{e:#}"));
                }
                me.reload();
            });
        }
        opts.append(&show);
        opts.append(&sw);
        let replies = gtk::DropDown::from_strings(&[
            tr!("Agents' replies go to players"),
            tr!("Agents' replies wait for my yes"),
        ]);
        replies.set_selected(drafts as u32);
        replies.set_tooltip_text(Some(tr!(
            "Whether an agent's reply (and its reward) goes to the player at once, or waits here as a draft \
             you send with one click"
        )));
        {
            let me = self.clone();
            replies.connect_selected_notify(move |d| {
                let r = {
                    let mut ctx = me.ctx.borrow_mut();
                    ctx.config.stats.feedback_agent_replies =
                        if d.selected() == 1 { "draft" } else { "send" }.into();
                    ctx.save_config()
                };
                if let Err(e) = r {
                    (me.toast)(&format!("{e:#}"));
                }
            });
        }
        opts.append(&replies);
        self.body.append(&opts);

        if let Some(g) = g {
            let text = if rewards.is_empty() {
                tr!("« {game} » declares no rewards yet: replies give nothing (the game's code lists them with Feedback.setRewards).", game = g.name).to_string()
            } else {
                let list: Vec<String> = rewards
                    .iter()
                    .map(|r| match r.max {
                        Some(m) => {
                            tr!("{name} (at most {max})", name = r.name, max = m).to_string()
                        }
                        None => r.name.clone(),
                    })
                    .collect();
                tr!("Rewards a reply can give: {list}", list = list.join(", ")).to_string()
            };
            self.body.append(&label(&text, &["caption", "dim-label"]));
        }

        if counts.total == 0 {
            let page = adw::StatusPage::builder()
                .icon_name("mail-unread-symbolic")
                .title(tr!("No feedback yet"))
                .description(tr!(
                    "Players' feedback arrives here once the game lets them send it: its code calls the Feedback \
                     module (in the RoVibe folder of its server code, kept up to date by RoVibe). An agent can add \
                     the button, the form and the rewards for you."
                ))
                .build();
            if let Some(g) = g {
                let b = gtk::Button::with_label(tr!("Ask an agent to add a feedback form…"));
                b.add_css_class("pill");
                b.set_halign(gtk::Align::Center);
                let me = self.clone();
                let slug = g.slug.clone();
                b.connect_clicked(move |_| (me.ask_agent)(slug.clone(), feedback::form_task(lang)));
                page.set_child(Some(&b));
            }
            self.body.append(&page);
            return;
        }
        if list.is_empty() {
            let l = label(tr!("Nothing here with these filters."), &["dim-label"]);
            l.set_margin_top(24);
            l.set_halign(gtk::Align::Center);
            self.body.append(&l);
            return;
        }
        for f in &list {
            self.body.append(&self.feedback_card(f, g.is_none(), hide));
        }
    }

    fn feedback_card(self: &Rc<Self>, f: &Feedback, all_games: bool, hide: bool) -> gtk::Box {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("card");
        card.add_css_class("rv-feedback");
        if f.status == "new" {
            card.add_css_class("rv-feedback-new");
        }

        // Who, when, what kind.
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let kind = gtk::Label::new(Some(&kind_label(&f.kind)));
        kind.add_css_class("rv-kind");
        kind.add_css_class(&format!("rv-kind-{}", f.kind));
        top.append(&kind);
        if let Some(p) = f.priority {
            let l = gtk::Label::new(Some(&format!("P{p}")));
            l.add_css_class("rv-kind");
            l.add_css_class(&format!("rv-priority-{p}"));
            l.set_tooltip_text(Some(tr!("Priority: 1 urgent, 3 low")));
            top.append(&l);
        }
        if let Some(c) = &f.category {
            let l = gtk::Label::new(Some(c));
            l.add_css_class("rv-kind");
            l.add_css_class("rv-kind-other");
            top.append(&l);
        }
        let mut whom = f.name.clone().unwrap_or_else(|| f.user_id.to_string());
        if all_games {
            whom = format!("{} · {whom}", f.game);
        }
        let who_l = gtk::Label::new(Some(&whom));
        who_l.add_css_class("heading");
        who_l.set_tooltip_text(Some(&tr!("Roblox user {id}", id = f.user_id)));
        top.append(&who_l);
        let when = gtk::Label::new(Some(&local(f.t as i64, "%d %b %H:%M")));
        when.add_css_class("dim-label");
        when.set_hexpand(true);
        when.set_xalign(0.0);
        top.append(&when);
        let st = gtk::Label::new(Some(&status_label(f)));
        st.add_css_class("dim-label");
        st.add_css_class("caption");
        top.append(&st);
        card.append(&top);

        // What they wrote, or the agent's summary in its place.
        let words = label(&f.text, &[]);
        words.set_selectable(true);
        if hide {
            match &f.summary {
                Some(s) => {
                    card.append(&label(s, &[]));
                    card.append(&label(
                        &tr!("Summary by {who}", who = who(f.triaged_by.as_deref())),
                        &["caption", "dim-label"],
                    ));
                }
                None => card.append(&label(
                    tr!("Not sorted yet: what the player wrote is hidden."),
                    &["dim-label"],
                )),
            }
            let rev = gtk::Revealer::new();
            rev.set_child(Some(&words));
            let b = gtk::Button::with_label(tr!("Show what they wrote"));
            b.add_css_class("flat");
            b.add_css_class("caption");
            b.set_halign(gtk::Align::Start);
            let r = rev.clone();
            b.connect_clicked(move |b| {
                r.set_reveal_child(!r.reveals_child());
                b.set_label(if r.reveals_child() {
                    tr!("Hide what they wrote")
                } else {
                    tr!("Show what they wrote")
                });
            });
            card.append(&b);
            card.append(&rev);
        } else {
            card.append(&words);
            if let Some(s) = &f.summary {
                card.append(&label(
                    &tr!(
                        "Summary by {who}: {summary}",
                        who = who(f.triaged_by.as_deref()),
                        summary = s
                    ),
                    &["caption", "dim-label"],
                ));
            }
        }
        if let Some(n) = &f.note {
            card.append(&label(&tr!("To do: {note}", note = n), &["caption"]));
        }

        // An agent's reply waiting for the developer's yes.
        if let Some(d) = f.draft.as_ref().filter(|_| f.status != "replied") {
            let bx = gtk::Box::new(gtk::Orientation::Vertical, 6);
            bx.add_css_class("rv-draft");
            let mut t = tr!(
                "Draft by {who}: {text}",
                who = who(d.by.as_deref()),
                text = d.text
            )
            .to_string();
            if let Some(r) = &d.reward {
                t.push_str(&format!("  ({})", reward_text(&r.name, r.amount)));
            }
            bx.append(&label(&t, &[]));
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let send = gtk::Button::with_label(tr!("Send"));
            send.add_css_class("suggested-action");
            {
                let me = self.clone();
                let id = f.id;
                send.connect_clicked(move |b| {
                    b.set_sensitive(false);
                    let me2 = me.clone();
                    run_rovibe(
                        vec!["feedback".into(), "send-draft".into(), id.to_string()],
                        move |r| {
                            match r {
                                Ok(_) => (me2.toast)(tr!(
                                    "Reply sent: the player gets it on their next visit"
                                )),
                                Err(e) => (me2.toast)(&e),
                            }
                            me2.reload();
                        },
                    );
                });
            }
            row.append(&send);
            let edit = gtk::Button::with_label(tr!("Edit…"));
            {
                let me = self.clone();
                let f = f.clone();
                edit.connect_clicked(move |_| me.reply_dialog(&f));
            }
            row.append(&edit);
            let drop = gtk::Button::with_label(tr!("Drop"));
            drop.add_css_class("flat");
            {
                let me = self.clone();
                let id = f.id;
                drop.connect_clicked(move |_| {
                    let _ = feedback::discard_draft(&me.ctx.borrow().db, id);
                    me.reload();
                });
            }
            row.append(&drop);
            bx.append(&row);
            card.append(&bx);
        }

        // The reply sent.
        if let Some(r) = &f.reply {
            let mut t = tr!(
                "Reply by {who}: {text}",
                who = who(f.replied_by.as_deref()),
                text = r
            )
            .to_string();
            if let Some(w) = &f.reward {
                t.push_str(&format!("  ({})", reward_text(&w.name, w.amount)));
            }
            card.append(&label(&t, &["rv-reply"]));
            card.append(&label(
                &match f.delivered_at {
                    Some(d) => tr!(
                        "Received by the player on {when}",
                        when = local(d as i64, "%d %b %H:%M")
                    )
                    .to_string(),
                    None => tr!("Waiting for the player's next visit").to_string(),
                },
                &["caption", "dim-label"],
            ));
        }

        // Actions.
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let reply = gtk::Button::with_label(if f.reply.is_some() {
            tr!("Reply again…")
        } else {
            tr!("Reply…")
        });
        {
            let me = self.clone();
            let f = f.clone();
            reply.connect_clicked(move |_| me.reply_dialog(&f));
        }
        actions.append(&reply);
        let mark = |text: &str, status: &'static str| {
            let b = gtk::Button::with_label(text);
            b.add_css_class("flat");
            let me = self.clone();
            let id = f.id;
            b.connect_clicked(move |_| {
                if let Err(e) = feedback::mark(&me.ctx.borrow().db, id, status, "user") {
                    (me.toast)(&format!("{e:#}"));
                }
                me.reload();
            });
            b
        };
        if f.status == "new" {
            actions.append(&mark(tr!("Mark read"), "read"));
        }
        if f.status == "ignored" {
            actions.append(&mark(tr!("Restore"), "read"));
        } else if f.status != "replied" {
            actions.append(&mark(tr!("Ignore"), "ignored"));
        }
        card.append(&actions);
        card
    }

    /// Reply to a player, with an optional reward (prefilled with an agent's draft).
    pub(super) fn reply_dialog(self: &Rc<Self>, f: &Feedback) {
        let (rewards, hide) = {
            let ctx = self.ctx.borrow();
            (
                feedback::rewards(&ctx.db, f.game_id).unwrap_or_default(),
                ctx.config.stats.feedback_hide_text,
            )
        };
        let d = adw::Dialog::builder()
            .title(tr!(
                "Reply to {player}",
                player = f.name.clone().unwrap_or_else(|| f.user_id.to_string())
            ))
            .content_width(520)
            .build();
        let header = adw::HeaderBar::new();
        let send = gtk::Button::with_label(tr!("Send"));
        send.add_css_class("suggested-action");
        header.pack_end(&send);
        let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
        b.set_margin_top(12);
        b.set_margin_bottom(12);
        b.set_margin_start(12);
        b.set_margin_end(12);
        let about = match (&f.summary, hide) {
            (Some(s), true) => s.clone(),
            _ => f.text.clone(),
        };
        let quote = label(&about, &["dim-label"]);
        quote.add_css_class("rv-quote");
        b.append(&quote);
        let view = gtk::TextView::new();
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_top_margin(8);
        view.set_bottom_margin(8);
        view.set_left_margin(8);
        view.set_right_margin(8);
        let draft = f.draft.clone();
        if let Some(d) = &draft {
            view.buffer().set_text(&d.text);
        }
        let frame = gtk::ScrolledWindow::builder()
            .child(&view)
            .min_content_height(120)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        frame.add_css_class("card");
        b.append(&crate::dictate::frame(&view, &frame));
        let count = label("", &["caption", "dim-label"]);
        count.set_xalign(1.0);
        let c = count.clone();
        let update = move |buf: &gtk::TextBuffer| {
            let n = buf
                .text(&buf.start_iter(), &buf.end_iter(), false)
                .chars()
                .count();
            c.set_text(&format!("{n} / {}", feedback::MAX_REPLY));
        };
        update(&view.buffer());
        view.buffer().connect_changed(update);
        b.append(&count);

        // The reward.
        let mut names = vec![tr!("No reward").to_string()];
        names.extend(rewards.iter().map(|r| r.name.clone()));
        let reward =
            gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let amount = gtk::SpinButton::with_range(1.0, 1_000_000.0, 1.0);
        amount.set_visible(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let rl = gtk::Label::new(Some(tr!("Reward")));
        rl.set_hexpand(true);
        rl.set_xalign(0.0);
        row.append(&rl);
        row.append(&reward);
        row.append(&amount);
        if rewards.is_empty() {
            reward.set_sensitive(false);
            reward.set_tooltip_text(Some(tr!(
                "The game declares no rewards yet (its code lists them with Feedback.setRewards)"
            )));
        }
        {
            let rewards = rewards.clone();
            let amount = amount.clone();
            reward.connect_selected_notify(move |d| {
                let i = d.selected() as usize;
                amount.set_visible(i > 0);
                if let Some(r) = i.checked_sub(1).and_then(|i| rewards.get(i)) {
                    amount.set_range(1.0, r.max.unwrap_or(1_000_000.0).max(1.0));
                }
            });
        }
        if let Some(r) = draft.as_ref().and_then(|d| d.reward.clone()) {
            if let Some(i) = rewards.iter().position(|k| k.name == r.name) {
                reward.set_selected(i as u32 + 1);
                amount.set_value(r.amount);
            }
        }
        b.append(&row);
        b.append(&label(
            tr!("The player gets it on their next visit; the game shows the reply and gives the reward."),
            &["caption", "dim-label"],
        ));
        let error = label("", &["error"]);
        error.set_visible(false);
        b.append(&error);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&header);
        tv.set_content(Some(&b));
        d.set_child(Some(&tv));

        let me = self.clone();
        let dd = d.clone();
        let id = f.id;
        send.connect_clicked(move |btn| {
            let buf = view.buffer();
            let text = buf
                .text(&buf.start_iter(), &buf.end_iter(), false)
                .to_string();
            let mut args = vec!["feedback".into(), "reply".into(), id.to_string(), text];
            let i = reward.selected() as usize;
            if let Some(r) = i.checked_sub(1).and_then(|i| rewards.get(i)) {
                args.extend([
                    "--reward".into(),
                    r.name.clone(),
                    "--amount".into(),
                    amount.value().to_string(),
                ]);
            }
            btn.set_sensitive(false);
            let (me, dd, error, btn) = (me.clone(), dd.clone(), error.clone(), btn.clone());
            run_rovibe(args, move |r| match r {
                Ok(_) => {
                    dd.close();
                    (me.toast)(tr!("Reply sent: the player gets it on their next visit"));
                    me.reload();
                }
                Err(e) => {
                    btn.set_sensitive(true);
                    error.set_text(&e);
                    error.set_visible(true);
                }
            });
        });
        d.present(Some(&self.root));
    }
}
