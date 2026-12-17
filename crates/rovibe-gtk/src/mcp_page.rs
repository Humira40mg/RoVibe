//! "MCP Control" page (plan §3.5, §6.4): the servers of RoVibe's own gateway, whether they run, their tools
//! and logs, free GPU memory, and adding a server from a folder (detect, review, test, save). A second tab
//! lists the servers Claude Code itself already has (read only: they are never changed here).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::claude_mcp::{self, Source};
use rovibe_core::mcp_setup::{self, Detected, Probe, ProbeError};
use rovibe_core::servers::{self, Instance, Manifest, Server};
use rovibe_core::util::{display_path, now};

use crate::dialogs::Shared;

pub struct McpPage {
    pub root: gtk::Widget,
    ctx: Shared,
    toast: Rc<dyn Fn(&str)>,
    list: gtk::ListBox,
    gpu: gtk::Label,
    summary: gtk::Label,
    /// Server names being tested, so their Test button shows it.
    testing: RefCell<Vec<String>>,
    /// Rows the user opened stay open across refreshes.
    expanded: Rc<RefCell<Vec<String>>>,
    /// "Gateway" and "Claude Code" tabs.
    tabs: gtk::Stack,
    /// Groups of the Claude Code tab, rebuilt by `refresh_claude`.
    claude_box: gtk::Box,
    claude_summary: gtk::Label,
}

fn clock(t: i64) -> String {
    glib::DateTime::from_unix_local(t)
        .and_then(|d| d.format("%H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn duration(ms: u64) -> String {
    if ms < 1000 {
        tr!("{ms} ms", ms)
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

fn gpu_text(v: &serde_json::Value) -> String {
    match (v["free_gb"].as_f64(), v["total_gb"].as_f64()) {
        (Some(f), Some(t)) => tr!("GPU: {f} GB free of {t} GB", f, t),
        _ => tr!("GPU: {v1}", v1 = v.as_str().unwrap_or("unknown")),
    }
}

fn parent_of(w: &impl IsA<gtk::Widget>) -> gtk::Widget {
    w.as_ref()
        .root()
        .map(|r| r.upcast::<gtk::Widget>())
        .unwrap_or_else(|| w.as_ref().clone())
}

impl McpPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<McpPage> {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.set_margin_top(12);
        content.set_margin_bottom(24);
        content.set_margin_start(12);
        content.set_margin_end(12);

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = gtk::Label::new(Some(tr!("RoVibe gateway")));
        title.add_css_class("title-3");
        title.set_xalign(0.0);
        let gpu = gtk::Label::new(Some(tr!("GPU: …")));
        gpu.add_css_class("dim-label");
        gpu.set_hexpand(true);
        gpu.set_xalign(1.0);
        let add = gtk::Button::with_label(tr!("Add MCP server…"));
        add.add_css_class("suggested-action");
        add.set_tooltip_text(Some(
            tr!("From a folder (a Python, Node or Rust MCP project) or a command (npx, uvx…): RoVibe tests it, then every agent gets its tools"),
        ));
        let free = gtk::Button::with_label(tr!("Free VRAM"));
        free.set_tooltip_text(Some(
            tr!("Stop every GPU-heavy server started by any agent's gateway (they restart on their next call)"),
        ));
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.set_tooltip_text(Some(tr!("Refresh")));
        top.append(&title);
        top.append(&gpu);
        top.append(&free);
        top.append(&add);
        top.append(&refresh);

        let summary = gtk::Label::new(None);
        summary.set_xalign(0.0);
        summary.set_wrap(true);
        summary.add_css_class("dim-label");
        summary.set_margin_top(6);
        summary.set_margin_bottom(12);

        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);

        let help = gtk::Label::new(Some(tr!(
            "Agents reach these servers through one MCP entry, `rovibe gateway` (see docs/GATEWAY.md). A server \
             starts on the first call of one of its tools and stops after the idle delay; Stop ends it now, the \
             gateway starts it again when needed. Remove only unregisters the folder: its files are never \
             touched."
        )));
        help.set_wrap(true);
        help.set_xalign(0.0);
        help.add_css_class("dim-label");
        help.add_css_class("caption");
        help.set_margin_top(12);

        content.append(&top);
        content.append(&summary);
        content.append(&list);
        content.append(&help);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(1100)
                    .child(&content)
                    .build(),
            )
            .build();

        let (claude_scroll, claude_box, claude_summary, claude_refresh) = claude_tab();
        let tabs = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vexpand(true)
            .build();
        tabs.add_titled(&scroll, Some("gateway"), tr!("RoVibe gateway"));
        tabs.add_titled(
            &claude_scroll,
            Some("claude"),
            tr!("Already in Claude Code"),
        );
        let switcher = gtk::StackSwitcher::builder()
            .stack(&tabs)
            .halign(gtk::Align::Center)
            .margin_top(12)
            .build();
        switcher.set_tooltip_text(Some(
            tr!("RoVibe gateway: the servers RoVibe adds to its agents. Already in Claude Code: the servers \
             your Claude Code has on its own, which every agent also gets."),
        ));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&switcher);
        root.append(&tabs);

        let page = Rc::new(McpPage {
            root: root.upcast(),
            ctx,
            toast,
            list,
            gpu,
            summary,
            testing: RefCell::new(vec![]),
            expanded: Rc::new(RefCell::new(vec![])),
            tabs: tabs.clone(),
            claude_box,
            claude_summary,
        });
        let p = page.clone();
        claude_refresh.connect_clicked(move |_| p.refresh_claude());
        let p = page.clone();
        tabs.connect_visible_child_name_notify(move |t| {
            if t.visible_child_name().as_deref() == Some("claude") {
                p.refresh_claude();
            }
        });
        let p = page.clone();
        refresh.connect_clicked(move |_| {
            p.reload();
            p.refresh_gpu();
        });
        let p = page.clone();
        add.connect_clicked(move |b| p.choose_source(b));
        let p = page.clone();
        free.connect_clicked(move |_| p.free_vram());
        page
    }

    /// Re-reads config.toml (the CLI may have changed it) and rebuilds the list.
    pub fn reload(self: &Rc<Self>) {
        {
            let mut ctx = self.ctx.borrow_mut();
            if let Ok(cfg) = rovibe_core::Config::load_or_default(&ctx.paths.config_file())
                && cfg != ctx.config
            {
                ctx.config = cfg;
            }
        }
        self.refresh();
    }

    /// Rebuilds the list from the config and the running instances (cheap: no process is started).
    pub fn refresh(self: &Rc<Self>) {
        while let Some(r) = self.list.row_at_index(0) {
            self.list.remove(&r);
        }
        let (all, live, paths) = {
            let ctx = self.ctx.borrow();
            (
                servers::all(&ctx.config),
                servers::live_instances(&ctx.db, now()).unwrap_or_default(),
                ctx.paths.clone(),
            )
        };
        let running = live.len();
        self.summary.set_text(&match (all.len(), running) {
            (0, _) => tr!("No server yet. The servers added here are given to every RoVibe agent; the MCP servers \
                       you added to Claude Code yourself keep working as they are.")
                .to_string(),
            (n, 0) => tr!("{n} server(s) registered, none running.", n),
            (n, r) => tr!("{n} server(s) registered, {r} running process(es).", n, r),
        });
        if all.is_empty() {
            let r = adw::ActionRow::builder()
                .title(tr!("No MCP server"))
                .subtitle(tr!("“Add MCP server…”: pick its folder (a Python, Node or Rust MCP project), or paste the command that starts it (npx …, uvx …)."))
                .build();
            self.list.append(&r);
        }
        for s in all {
            match s {
                Ok(s) => {
                    let mine: Vec<Instance> = live
                        .iter()
                        .filter(|i| i.server == s.name)
                        .cloned()
                        .collect();
                    let row = self.server_row(&s, &mine, &paths);
                    self.list.append(&row);
                }
                Err((folder, err)) => {
                    let r = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(&folder).as_str())
                        .subtitle(glib::markup_escape_text(&err).as_str())
                        .build();
                    r.add_css_class("error");
                    let rm = gtk::Button::with_label(tr!("Remove…"));
                    rm.set_valign(gtk::Align::Center);
                    rm.add_css_class("flat");
                    let me = self.clone();
                    rm.connect_clicked(move |b| me.confirm_remove(b, &folder));
                    r.add_suffix(&rm);
                    self.list.append(&r);
                }
            }
        }
    }

    fn server_row(
        self: &Rc<Self>,
        s: &Server,
        mine: &[Instance],
        paths: &rovibe_core::Paths,
    ) -> adw::ExpanderRow {
        let tools = mcp_setup::cached_tools(paths, &s.name);
        let mut bits = vec![s.mode.clone()];
        bits.push(match &tools {
            Some(t) => tr!("{t} tools", t = t.len()),
            None => tr!("tools not listed yet").into(),
        });
        if s.gpu {
            bits.push(match s.manifest.vram_mb {
                Some(v) => tr!("GPU ~{v1} GB", v1 = format!("{:.1}", v as f64 / 1024.0)),
                None => "GPU".into(),
            });
        }
        if !s.generators.is_empty() {
            bits.push(tr!(
                "generators: {v1}{v2}",
                v1 = s.generators.join(", "),
                v2 = s
                    .kind
                    .as_deref()
                    .map(|k| format!(" ({k})"))
                    .unwrap_or_default()
            ));
        }
        bits.push(display_path(&s.folder));
        let row = adw::ExpanderRow::builder()
            .title(glib::markup_escape_text(&s.name).as_str())
            .subtitle(glib::markup_escape_text(&bits.join(" · ")).as_str())
            .expanded(self.expanded.borrow().contains(&s.name))
            .build();
        let open = self.expanded.clone();
        let n = s.name.clone();
        row.connect_expanded_notify(move |r| {
            let mut o = open.borrow_mut();
            o.retain(|x| x != &n);
            if r.is_expanded() {
                o.push(n.clone());
            }
        });

        let state = gtk::Label::new(None);
        state.set_valign(gtk::Align::Center);
        if mine.is_empty() {
            state.set_text(tr!("stopped"));
            state.add_css_class("dim-label");
        } else {
            let since = mine.iter().map(|i| i.started_at).min().unwrap_or(0);
            state.set_text(&if mine.len() == 1 {
                tr!("running since {v1}", v1 = clock(since))
            } else {
                tr!(
                    "{mine} running since {v2}",
                    mine = mine.len(),
                    v2 = clock(since)
                )
            });
            state.add_css_class("success");
            state.set_tooltip_text(Some(
                &mine
                    .iter()
                    .map(|i| {
                        tr!(
                            "pid {pid} (gateway pid {gateway_pid})",
                            pid = i.pid,
                            gateway_pid = i.gateway_pid
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ));
        }
        row.add_suffix(&state);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        buttons.set_valign(gtk::Align::Center);
        let test = gtk::Button::with_label(if self.testing.borrow().contains(&s.name) {
            tr!("Testing…")
        } else {
            tr!("Test")
        });
        test.set_sensitive(!self.testing.borrow().contains(&s.name));
        test.set_tooltip_text(Some(tr!(
            "Start it once (initialize + tools/list, 30 s), list its tools, stop it"
        )));
        let logs = gtk::Button::with_label(tr!("Logs"));
        let stop = gtk::Button::with_label(tr!("Stop"));
        stop.set_visible(!mine.is_empty());
        stop.set_tooltip_text(Some(tr!(
            "Stop it now; the gateway starts it again on the next call"
        )));
        for b in [&test, &logs, &stop] {
            b.add_css_class("flat");
            buttons.append(b);
        }
        row.add_suffix(&buttons);

        let me = self.clone();
        let srv = s.clone();
        test.connect_clicked(move |_| me.test(srv.clone()));
        let me = self.clone();
        let name = s.name.clone();
        logs.connect_clicked(move |b| me.show_logs(b, &name));
        let me = self.clone();
        let inst = mine.to_vec();
        stop.connect_clicked(move |_| me.stop(&inst));

        // Details: manifest, tools, remove.
        let detail = |title: &str, text: &str| {
            let r = adw::ActionRow::builder()
                .title(title)
                .subtitle(glib::markup_escape_text(text).as_str())
                .build();
            r.set_subtitle_selectable(true);
            r
        };
        if !s.manifest.description.is_empty() {
            row.add_row(&detail(tr!("Description"), &s.manifest.description));
        }
        let cmd = std::iter::once(s.manifest.command.clone())
            .chain(s.manifest.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        row.add_row(&detail(tr!("Command"), &cmd));
        if let Some(t) = &tools {
            let names: Vec<&str> = t.iter().filter_map(|x| x["name"].as_str()).collect();
            row.add_row(&detail(tr!("Tools"), &names.join(", ")));
        }
        let rm_row = adw::ActionRow::builder()
            .title(tr!("Unregister"))
            .subtitle(tr!(
                "Removes it from RoVibe's gateway only; the folder and its files stay."
            ))
            .build();
        let rm = gtk::Button::with_label(tr!("Remove…"));
        rm.set_valign(gtk::Align::Center);
        rm.add_css_class("destructive-action");
        let me = self.clone();
        let name = s.name.clone();
        rm.connect_clicked(move |b| me.confirm_remove(b, &name));
        rm_row.add_suffix(&rm);
        row.add_row(&rm_row);
        row
    }

    /// Shows the "Already in Claude Code" tab (for screenshots and links).
    pub fn show_claude_tab(self: &Rc<Self>) {
        self.tabs.set_visible_child_name("claude");
        self.refresh_claude();
    }

    /// Re-reads Claude Code's own MCP config (read only) for the environment roots and code folders.
    pub fn refresh_claude(self: &Rc<Self>) {
        while let Some(c) = self.claude_box.first_child() {
            self.claude_box.remove(&c);
        }
        let (folders, strict) = {
            let ctx = self.ctx.borrow();
            let mut f: Vec<PathBuf> = ctx
                .config
                .environments
                .iter()
                .map(|e| e.root_path())
                .collect();
            for g in rovibe_core::games::list(&ctx.db, None).unwrap_or_default() {
                if let Some(c) = rovibe_core::games::folders(&ctx.config, &g).remove("code") {
                    f.push(c);
                }
            }
            let strict = ctx
                .config
                .agents
                .claude_args
                .iter()
                .any(|a| a == "--strict-mcp-config");
            (f, strict)
        };
        let l = claude_mcp::list(&claude_mcp::Files::from_env(), &folders);
        let ours = |n: &str| n == "rovibe" || n == "rovibe-gateway";
        let theirs = l.servers.iter().filter(|s| !ours(&s.name)).count();
        let mut text = match theirs {
            0 => tr!("Claude Code has no MCP server of its own here. The servers you add with “claude mcp add” \
                  (or /mcp in a session) show up in this list.")
                .to_string(),
            n => tr!("{n} server(s) that Claude Code already has. Every RoVibe agent gets them too, on top of \
                 the RoVibe gateway: there is no need to add them again.", n),
        };
        if strict {
            text.push_str(
                tr!(" Your agent settings pass --strict-mcp-config, so agents only get RoVibe's own servers."),
            );
        }
        if l.managed_only {
            text.push_str(tr!(
                " Your organization's managed-mcp.json is in force: only its servers load."
            ));
        }
        self.claude_summary.set_text(&text);

        let mut current: Option<(Source, gtk::ListBox)> = None;
        for s in &l.servers {
            let same = current.as_ref().is_some_and(|(src, _)| *src == s.source);
            if !same {
                let group = adw::PreferencesGroup::builder()
                    .title(glib::markup_escape_text(&s.source.label()).as_str())
                    .description(match &s.source {
                        Source::User => tr!("claude mcp add --scope user: every folder"),
                        Source::Local(_) => tr!("claude mcp add (local scope): this folder and the ones below"),
                        Source::Project(_) => tr!("A .mcp.json file shared with the folder (Claude asks once before using it)"),
                        Source::Plugin(_) => tr!("Comes with an installed Claude Code plugin"),
                        Source::Managed => tr!("Set by an administrator"),
                    })
                    .margin_bottom(12)
                    .build();
                let list = gtk::ListBox::new();
                list.add_css_class("boxed-list");
                list.set_selection_mode(gtk::SelectionMode::None);
                group.add(&list);
                self.claude_box.append(&group);
                current = Some((s.source.clone(), list));
            }
            let mut sub = format!("{} · {}", s.transport, s.target);
            if s.secrets > 0 {
                sub.push_str(&tr!(" · {secrets} hidden setting(s)", secrets = s.secrets));
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&s.name).as_str())
                .subtitle(glib::markup_escape_text(&sub).as_str())
                .subtitle_lines(2)
                .build();
            let chip = |text: &str, class: &str| {
                let l = gtk::Label::new(Some(text));
                l.add_css_class("caption");
                l.add_css_class(class);
                l.set_valign(gtk::Align::Center);
                l
            };
            if ours(&s.name) {
                row.add_suffix(&chip("RoVibe", "accent"));
            }
            if s.off.is_empty() {
                row.add_suffix(&chip("on", "success"));
            } else {
                let c = chip("off", "dim-label");
                c.set_tooltip_text(Some(&s.off.join("\n")));
                row.add_suffix(&c);
                row.set_subtitle(&glib::markup_escape_text(&format!(
                    "{sub}\n{}",
                    s.off.join(" · ")
                )));
            }
            if let Some((_, list)) = &current {
                list.append(&row);
            }
        }
        for p in &l.problems {
            let w = gtk::Label::new(Some(&tr!("Could not read {p}", p)));
            w.set_wrap(true);
            w.set_xalign(0.0);
            w.add_css_class("error");
            self.claude_box.append(&w);
        }
    }

    pub fn refresh_gpu(self: &Rc<Self>) {
        let gpu = self.gpu.clone();
        glib::spawn_future_local(async move {
            if let Ok(v) = gio::spawn_blocking(mcp_setup::gpu_memory).await {
                gpu.set_text(&gpu_text(&v));
            }
        });
    }

    fn free_vram(self: &Rc<Self>) {
        let r = {
            let ctx = self.ctx.borrow();
            servers::free_vram(&ctx.db, None, now())
        };
        match r {
            Ok(v) if v.is_empty() => (self.toast)(tr!("No GPU-heavy server was running")),
            Ok(v) => {
                let names: Vec<&str> = v.iter().map(|i| i.server.as_str()).collect();
                (self.toast)(&tr!("Stopped {v1}", v1 = names.join(", ")));
                let ctx = self.ctx.borrow();
                let _ = rovibe_core::journal::log(
                    &ctx.db,
                    "user",
                    None,
                    "gateway.free_vram",
                    &serde_json::json!({ "stopped": names }),
                );
            }
            Err(e) => (self.toast)(&tr!("Cannot free VRAM: {e}", e = format!("{:#}", e))),
        }
        self.refresh();
        self.refresh_gpu();
    }

    fn stop(self: &Rc<Self>, inst: &[Instance]) {
        {
            let ctx = self.ctx.borrow();
            for i in inst {
                if let Err(e) = mcp_setup::stop_instance(&ctx.db, i, now()) {
                    drop(ctx);
                    (self.toast)(&tr!(
                        "Cannot stop {server}: {e}",
                        server = i.server,
                        e = format!("{:#}", e)
                    ));
                    return;
                }
            }
        }
        if let Some(i) = inst.first() {
            (self.toast)(&tr!("Stopped {server}", server = i.server));
        }
        self.refresh();
        self.refresh_gpu();
    }

    fn test(self: &Rc<Self>, s: Server) {
        self.testing.borrow_mut().push(s.name.clone());
        self.refresh();
        let me = self.clone();
        let paths = self.ctx.borrow().paths.clone();
        glib::spawn_future_local(async move {
            let (folder, m) = (s.folder.clone(), s.manifest.clone());
            let r = gio::spawn_blocking(move || {
                mcp_setup::probe(&folder, &m, mcp_setup::PROBE_TIMEOUT)
            })
            .await
            .unwrap_or_else(|_| {
                Err(ProbeError {
                    message: tr!("the test thread stopped").into(),
                    stderr: String::new(),
                })
            });
            me.testing.borrow_mut().retain(|n| n != &s.name);
            match &r {
                Ok(p) => {
                    mcp_setup::write_cache(&paths, &s.name, &p.tools, p.instructions.as_deref());
                    (me.toast)(&tr!(
                        "{name}: {tools} tools, answered in {v3}",
                        name = s.name,
                        tools = p.tools.len(),
                        v3 = duration(p.elapsed_ms)
                    ));
                }
                Err(e) => {
                    let parent = parent_of(&me.list);
                    text_dialog(
                        &parent,
                        &tr!("Test of {name} failed", name = s.name),
                        &e.to_string(),
                    );
                }
            }
            me.refresh();
        });
    }

    fn show_logs(self: &Rc<Self>, b: &gtk::Button, name: &str) {
        let f = mcp_setup::log_file(&self.ctx.borrow().paths, name);
        let text = mcp_setup::tail(&f, 300).unwrap_or_else(|e| e);
        text_dialog(
            &parent_of(b),
            &format!("{name} — {}", display_path(&f)),
            if text.is_empty() {
                tr!("(empty log)")
            } else {
                &text
            },
        );
    }

    fn confirm_remove(self: &Rc<Self>, b: &gtk::Button, key: &str) {
        let d = adw::AlertDialog::new(
            Some(&tr!("Unregister « {key} »?", key)),
            Some(tr!(
                "Agents will no longer see its tools through RoVibe's gateway. Its folder and files are not touched."
            )),
        );
        d.add_responses(&[("cancel", tr!("Cancel")), ("remove", tr!("Unregister"))]);
        d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        d.set_close_response("cancel");
        let me = self.clone();
        let key = key.to_string();
        d.connect_response(None, move |_, r| {
            if r != "remove" {
                return;
            }
            let res = {
                let mut ctx = me.ctx.borrow_mut();
                servers::remove(&mut ctx.config, &key).and_then(|e| ctx.save_config().map(|_| e))
            };
            match res {
                Ok(e) => (me.toast)(&tr!(
                    "Unregistered {folder} (files untouched)",
                    folder = e.folder
                )),
                Err(e) => (me.toast)(&format!("{e:#}")),
            }
            me.refresh();
        });
        d.present(Some(&parent_of(b)));
    }

    /// First step of "Add MCP server…": a folder, or a command.
    fn choose_source(self: &Rc<Self>, b: &gtk::Button) {
        let parent = parent_of(b);
        let group = adw::PreferencesGroup::builder()
            .description(
                tr!("RoVibe starts it once to check it works and list its tools, then gives it to every agent."),
            )
            .build();
        let row = |title: &str, sub: &str, icon: &str| {
            let r = adw::ActionRow::builder()
                .title(title)
                .subtitle(sub)
                .activatable(true)
                .build();
            r.add_prefix(&gtk::Image::from_icon_name(icon));
            r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            group.add(&r);
            r
        };
        let folder = row(
            tr!("A folder on this computer"),
            tr!("A Python, Node or Rust MCP project, or a folder with a manifest.json"),
            "folder-symbolic",
        );
        let command = row(
            tr!("A command"),
            tr!(
                "What its README says to run, e.g. npx -y @modelcontextprotocol/server-memory or uvx mcp-server-fetch"
            ),
            "utilities-terminal-symbolic",
        );
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(
            &adw::Clamp::builder()
                .child(&group)
                .margin_top(12)
                .margin_bottom(18)
                .margin_start(12)
                .margin_end(12)
                .build(),
        ));
        let dialog = adw::Dialog::builder()
            .title(tr!("Add an MCP server"))
            .content_width(520)
            .child(&view)
            .build();
        let (me, d, p) = (self.clone(), dialog.clone(), parent.clone());
        folder.connect_activated(move |_| {
            d.close();
            me.pick_folder_for(&p);
        });
        let (me, d, p) = (self.clone(), dialog.clone(), parent.clone());
        command.connect_activated(move |_| {
            d.close();
            me.command_dialog(&p);
        });
        dialog.present(Some(&parent));
    }

    /// A server started by a command: RoVibe keeps its manifest in its own data folder.
    fn command_dialog(self: &Rc<Self>, parent: &gtk::Widget) {
        let entry = adw::EntryRow::builder()
            .title(tr!("Command"))
            .activates_default(true)
            .build();
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        list.append(&entry);
        let d = adw::AlertDialog::new(
            Some(tr!("Add a server from a command")),
            Some(tr!(
                "Paste the command its README gives to start it (the part after `claude mcp add <name> --`, if it shows that)."
            )),
        );
        d.set_extra_child(Some(&list));
        d.add_responses(&[("cancel", tr!("Cancel")), ("next", tr!("Continue"))]);
        d.set_response_appearance("next", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("next"));
        let me = self.clone();
        let p = parent.clone();
        let entry2 = entry.clone();
        d.connect_response(None, move |_, r| {
            let entry = &entry2;
            if r != "next" {
                return;
            }
            let words = split_args(entry.text().as_str());
            let Some((program, args)) = words.split_first() else {
                return (me.toast)(tr!("No command given"));
            };
            let name = command_name(program, args);
            let base = me.ctx.borrow().paths.data_dir.join("mcp-servers");
            let mut folder = base.join(&name);
            let mut n = 2;
            while folder.exists() {
                folder = base.join(format!("{name}-{n}"));
                n += 1;
            }
            if let Err(e) = std::fs::create_dir_all(&folder) {
                return (me.toast)(&e.to_string());
            }
            let found = Detected {
                kind: "command",
                manifest: Manifest {
                    name: name.clone(),
                    description: String::new(),
                    command: program.clone(),
                    args: args.to_vec(),
                    env: Default::default(),
                    vram_mb: None,
                },
                notes: vec![tr!(
                    "Started with a command; RoVibe keeps its manifest.json in {folder}",
                    folder = display_path(&folder)
                )],
            };
            AddDialog::show(me.clone(), &p, folder, found);
        });
        d.present(Some(parent));
        d.set_focus(Some(&entry));
    }

    fn pick_folder_for(self: &Rc<Self>, parent: &gtk::Widget) {
        let fd = gtk::FileDialog::builder()
            .title(tr!("Folder of the MCP server"))
            .modal(true)
            .build();
        let me = self.clone();
        let parent = parent.clone();
        let win = parent.root().and_downcast::<gtk::Window>();
        fd.select_folder(win.as_ref(), gio::Cancellable::NONE, move |r| {
            if let Ok(f) = r
                && let Some(p) = f.path()
            {
                me.add_dialog(&parent, p);
            }
        });
    }

    /// Review → test → save, for a folder (plan §3.5).
    pub fn add_dialog(self: &Rc<Self>, parent: &gtk::Widget, folder: PathBuf) {
        let found = match mcp_setup::detect(&folder) {
            Ok(d) => d,
            Err(e) => return (self.toast)(&format!("{e:#}")),
        };
        AddDialog::show(self.clone(), parent, folder, found);
    }
}

/// The "Already in Claude Code" tab: scroller, box of groups, summary label and refresh button.
fn claude_tab() -> (gtk::ScrolledWindow, gtk::Box, gtk::Label, gtk::Button) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.set_margin_top(12);
    content.set_margin_bottom(24);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(tr!("Already in Claude Code")));
    title.add_css_class("title-3");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh.set_tooltip_text(Some(tr!("Read Claude Code's config again")));
    top.append(&title);
    top.append(&refresh);
    let summary = gtk::Label::new(None);
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.add_css_class("dim-label");
    summary.set_margin_top(6);
    summary.set_margin_bottom(12);
    let groups = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let help = gtk::Label::new(Some(tr!(
        "Read from Claude Code's own files (~/.claude.json, the .mcp.json of your environment and code \
         folders, installed plugins), never changed here: add, change or remove these with “claude mcp …” \
         or /mcp in a Claude Code session. Keys and other values set in their environment are not shown. \
         Connectors from your claude.ai account are not listed. “off” means turned off in /mcp for that \
         folder, or its plugin is turned off."
    )));
    help.set_wrap(true);
    help.set_xalign(0.0);
    help.add_css_class("dim-label");
    help.add_css_class("caption");
    help.set_margin_top(12);
    content.append(&top);
    content.append(&summary);
    content.append(&groups);
    content.append(&help);
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(
            &adw::Clamp::builder()
                .maximum_size(1100)
                .child(&content)
                .build(),
        )
        .build();
    (scroll, groups, summary, refresh)
}

fn text_dialog(parent: &gtk::Widget, title: &str, text: &str) {
    let view = gtk::TextView::new();
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_monospace(true);
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.buffer().set_text(text);
    view.set_top_margin(8);
    view.set_left_margin(8);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&view)
        .min_content_height(420)
        .build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    tv.set_content(Some(&scroll));
    let d = adw::Dialog::builder()
        .title(title)
        .content_width(820)
        .child(&tv)
        .build();
    // Show the end of a log.
    let end = view.buffer().end_iter();
    let mark = view.buffer().create_mark(None, &end, false);
    view.scroll_to_mark(&mark, 0.0, false, 0.0, 1.0);
    d.present(Some(parent));
}

/// Splits arguments on spaces; double quotes group words.
pub(crate) fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A server name from its command: `npx -y @scope/server-memory` → `server-memory`.
fn command_name(program: &str, args: &[String]) -> String {
    let launchers = [
        "npx", "uvx", "bunx", "pnpm", "dlx", "uv", "run", "pipx", "node", "python", "python3",
        "deno",
    ];
    let pick = args
        .iter()
        .find(|a| !a.starts_with('-') && !launchers.contains(&a.as_str()))
        .map(String::as_str)
        .filter(|_| {
            let p = std::path::Path::new(program);
            launchers.contains(&p.file_name().and_then(|n| n.to_str()).unwrap_or(""))
        })
        .unwrap_or(program);
    let mut parts = pick.rsplit(['/', '\\']);
    let mut last = parts.next().unwrap_or(pick);
    // `…/notes-mcp/server.py` → `notes-mcp`: a generic file name says less than its folder.
    let generic = ["server", "main", "index", "app", "cli", "__main__", "mcp"];
    if generic.iter().any(|g| last.split('.').next() == Some(*g))
        && let Some(dir) = parts.next().filter(|d| !d.is_empty() && *d != "src")
    {
        last = dir;
    }
    let last = last.split('@').find(|s| !s.is_empty()).unwrap_or(last);
    let stem = last
        .strip_suffix(".py")
        .or_else(|| last.strip_suffix(".js"))
        .unwrap_or(last);
    let s = rovibe_core::util::slugify(stem);
    if s.is_empty() { "mcp-server".into() } else { s }
}

pub(crate) fn join_args(a: &[String]) -> String {
    a.iter()
        .map(|x| {
            if x.is_empty() || x.contains(char::is_whitespace) {
                format!("\"{x}\"")
            } else {
                x.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct AddDialog {
    page: Rc<McpPage>,
    folder: PathBuf,
    existing: Option<Manifest>,
    dialog: adw::Dialog,
    name: adw::EntryRow,
    description: adw::EntryRow,
    command: adw::EntryRow,
    args: adw::EntryRow,
    env: adw::EntryRow,
    vram: adw::EntryRow,
    mode: adw::ComboRow,
    generators: adw::EntryRow,
    kind: adw::EntryRow,
    advanced: adw::ExpanderRow,
    saved: std::cell::Cell<bool>,
    result: gtk::Label,
    tools: gtk::Label,
    spinner: gtk::Spinner,
    test: gtk::Button,
    save: gtk::Button,
    save_anyway: gtk::Button,
    /// The manifest that last passed a test.
    passed: RefCell<Option<(Manifest, Probe)>>,
}

const MODES: [&str; 3] = ["dispo", "auto", "direct"];
const MODE_LABELS: [&str; 3] = [
    tr_noop!("dispo: started on demand"),
    tr_noop!("auto: tools listed upfront"),
    tr_noop!("direct: not served by the gateway"),
];

impl AddDialog {
    fn show(page: Rc<McpPage>, parent: &gtk::Widget, folder: PathBuf, found: Detected) {
        let m = &found.manifest;
        let entry = |title: &str, text: &str| {
            let e = adw::EntryRow::builder().title(title).build();
            e.set_text(text);
            e
        };
        let name = entry(tr!("Name"), &m.name);
        let description = entry(tr!("Description"), &m.description);
        crate::dictate::row(&name);
        crate::dictate::row(&description);
        let command = entry(
            tr!("Command (relative to the folder, ~/…, or a program on the PATH)"),
            &m.command,
        );
        let args = entry(
            tr!("Arguments (quote those with spaces)"),
            &join_args(&m.args),
        );
        let env = entry(
            tr!("Environment (KEY=value; KEY2=value)"),
            &m.env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        );
        let vram = entry(
            tr!("VRAM estimate in MB (empty: no GPU)"),
            &m.vram_mb.map(|v| v.to_string()).unwrap_or_default(),
        );
        let mode = adw::ComboRow::builder()
            .title(tr!("Mode"))
            .model(&gtk::StringList::new(
                &MODE_LABELS.map(rovibe_core::i18n::tr),
            ))
            .build();
        let generators = entry(tr!("Generator tools, comma-separated (optional)"), "");
        let kind = entry(
            tr!("Asset kind they produce: sfx, music, voice, model… (optional)"),
            "",
        );

        let what = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let where_ = gtk::Label::new(Some(&display_path(&folder)));
        where_.add_css_class("heading");
        where_.set_xalign(0.0);
        where_.set_wrap(true);
        let notes = gtk::Label::new(Some(&found.notes.join("\n")));
        notes.add_css_class("dim-label");
        notes.set_xalign(0.0);
        notes.set_wrap(true);
        what.append(&where_);
        what.append(&notes);
        // Only the name is needed; the rest is filled in and folded away.
        let main_group = adw::PreferencesGroup::new();
        main_group.add(&name);
        let advanced = adw::ExpanderRow::builder()
            .title(tr!("Advanced settings"))
            .subtitle(if found.kind == "manifest" {
                tr!("From its manifest.json: command, arguments, environment, GPU, gateway mode")
            } else {
                tr!("Proposed by RoVibe (manifest.json written on Add): command, arguments, environment, GPU, gateway mode")
            })
            .build();
        for r in [
            description.upcast_ref::<gtk::Widget>(),
            command.upcast_ref(),
            args.upcast_ref(),
            env.upcast_ref(),
            vram.upcast_ref(),
            mode.upcast_ref(),
            generators.upcast_ref(),
            kind.upcast_ref(),
        ] {
            advanced.add_row(r);
        }
        main_group.add(&advanced);

        let result = gtk::Label::new(Some(tr!(
            "Testing: RoVibe starts it once and asks for its tools…"
        )));
        result.set_wrap(true);
        result.set_xalign(0.0);
        result.set_hexpand(true);
        result.set_selectable(true);
        let tools = gtk::Label::new(None);
        tools.set_wrap(true);
        tools.set_xalign(0.0);
        tools.set_selectable(true);
        tools.add_css_class("caption");
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        let test = gtk::Button::with_label(tr!("Test again"));
        let save = gtk::Button::with_label(tr!("Add"));
        save.add_css_class("suggested-action");
        save.set_sensitive(false);
        let save_anyway = gtk::Button::with_label(tr!("Add anyway"));
        save_anyway.add_css_class("flat");
        save_anyway.set_visible(false);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.append(&spinner);
        actions.append(&result);
        let gap = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        gap.set_hexpand(true);
        actions.append(&gap);
        actions.append(&save_anyway);

        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.append(&what);
        body.append(&actions);
        body.append(&tools);
        body.append(&main_group);

        let header = adw::HeaderBar::new();
        header.pack_start(&test);
        header.pack_end(&save);
        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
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
        let dialog = adw::Dialog::builder()
            .title(tr!("Add an MCP server"))
            .content_width(640)
            .content_height(720)
            .child(&view)
            .build();

        let d = Rc::new(AddDialog {
            page,
            folder,
            existing: (found.kind == "manifest").then(|| found.manifest.clone()),
            dialog: dialog.clone(),
            name,
            description,
            command,
            args,
            env,
            vram,
            mode,
            generators,
            kind,
            advanced,
            saved: std::cell::Cell::new(false),
            result,
            tools,
            spinner,
            test: test.clone(),
            save: save.clone(),
            save_anyway: save_anyway.clone(),
            passed: RefCell::new(None),
        });
        // Any edit of the manifest invalidates the last test.
        for r in [
            &d.name,
            &d.description,
            &d.command,
            &d.args,
            &d.env,
            &d.vram,
        ] {
            let dd = d.clone();
            r.connect_changed(move |_| dd.update_save());
        }
        let dd = d.clone();
        test.connect_clicked(move |_| dd.run_test());
        let dd = d.clone();
        save.connect_clicked(move |_| dd.save());
        let dd = d.clone();
        save_anyway.connect_clicked(move |_| dd.save());
        // A command's folder is RoVibe's own: leave nothing behind when the dialog is cancelled.
        if found.kind == "command" {
            let dd = d.clone();
            dialog.connect_closed(move |_| {
                if !dd.saved.get() {
                    let _ = std::fs::remove_file(dd.folder.join("manifest.json"));
                    let _ = std::fs::remove_dir(&dd.folder);
                }
            });
        }
        dialog.present(Some(parent));
        d.run_test();
    }

    fn manifest(&self) -> Result<Manifest, String> {
        let mut env = std::collections::BTreeMap::new();
        for part in self.env.text().split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (k, v) = part
                .split_once('=')
                .ok_or_else(|| tr!("environment: « {part} » is not KEY=value", part))?;
            env.insert(k.trim().to_string(), v.trim().to_string());
        }
        let vram = self.vram.text();
        let vram_mb = if vram.trim().is_empty() {
            None
        } else {
            Some(
                vram.trim()
                    .parse::<u64>()
                    .map_err(|_| tr!("VRAM: a number of MB").to_string())?,
            )
        };
        let name = rovibe_core::util::slugify(self.name.text().as_str());
        if name.is_empty() {
            return Err(tr!("a name is needed").into());
        }
        if self.command.text().trim().is_empty() {
            return Err(tr!("a command is needed").into());
        }
        Ok(Manifest {
            name,
            description: self.description.text().trim().to_string(),
            command: self.command.text().trim().to_string(),
            args: split_args(self.args.text().as_str()),
            env,
            vram_mb,
        })
    }

    fn update_save(&self) {
        let ok = match (self.manifest(), &*self.passed.borrow()) {
            (Ok(m), Some((p, _))) => &m == p,
            _ => false,
        };
        self.save.set_sensitive(ok);
    }

    fn run_test(self: &Rc<Self>) {
        let m = match self.manifest() {
            Ok(m) => m,
            Err(e) => {
                self.result.set_text(&e);
                return;
            }
        };
        self.test.set_sensitive(false);
        self.spinner.set_visible(true);
        self.spinner.start();
        self.result.set_text(tr!("Starting it…"));
        self.tools.set_text("");
        let me = self.clone();
        let folder = self.folder.clone();
        glib::spawn_future_local(async move {
            let m2 = m.clone();
            let r = gio::spawn_blocking(move || {
                mcp_setup::probe(&folder, &m2, mcp_setup::PROBE_TIMEOUT)
            })
            .await
            .unwrap_or_else(|_| {
                Err(ProbeError {
                    message: tr!("the test thread stopped").into(),
                    stderr: String::new(),
                })
            });
            me.spinner.stop();
            me.spinner.set_visible(false);
            me.test.set_sensitive(true);
            match r {
                Ok(p) => {
                    me.result.set_text(&tr!(
                        "✓ It works: {server} answered in {v2} with {tools} tools. Click Add.",
                        server = p.server,
                        v2 = duration(p.elapsed_ms),
                        tools = p.tools.len()
                    ));
                    me.tools.set_text(&p.tool_names().join(", "));
                    me.save_anyway.set_visible(false);
                    *me.passed.borrow_mut() = Some((m, p));
                }
                Err(e) => {
                    me.result.set_text(&tr!("✗ It did not answer: {e}\nCheck the command in Advanced settings, then Test again.", e));
                    me.advanced.set_expanded(true);
                    me.save_anyway.set_visible(true);
                    *me.passed.borrow_mut() = None;
                }
            }
            me.update_save();
        });
    }

    fn save(self: &Rc<Self>) {
        let m = match self.manifest() {
            Ok(m) => m,
            Err(e) => return self.result.set_text(&e),
        };
        if self.existing.as_ref() != Some(&m)
            && let Err(e) = mcp_setup::write_manifest(&self.folder, &m)
        {
            return self.result.set_text(&format!("{e:#}"));
        }
        let mode = MODES[(self.mode.selected() as usize).min(2)];
        let generators: Vec<String> = self
            .generators
            .text()
            .split(',')
            .map(|g| g.trim().to_string())
            .filter(|g| !g.is_empty())
            .collect();
        let kind = Some(self.kind.text().trim().to_string()).filter(|k| !k.is_empty());
        let r = {
            let mut ctx = self.page.ctx.borrow_mut();
            servers::add(&mut ctx.config, &self.folder, mode, None).and_then(|s| {
                if let Some(e) = ctx.config.mcp_servers.last_mut() {
                    e.generators = generators;
                    e.kind = kind;
                }
                ctx.config.validate()?;
                ctx.save_config()?;
                Ok((s, ctx.paths.clone()))
            })
        };
        match r {
            Ok((s, paths)) => {
                if let Some((_, p)) = &*self.passed.borrow() {
                    mcp_setup::write_cache(&paths, &s.name, &p.tools, p.instructions.as_deref());
                }
                self.saved.set(true);
                (self.page.toast)(&tr!(
                    "« {name} » added: agents started from now on get its tools",
                    name = s.name
                ));
                self.dialog.close();
                self.page.refresh();
            }
            Err(e) => {
                // A failed validation must not leave a half-added entry in memory.
                let mut ctx = self.page.ctx.borrow_mut();
                if let Ok(cfg) = rovibe_core::Config::load_or_default(&ctx.paths.config_file()) {
                    ctx.config = cfg;
                }
                drop(ctx);
                self.result.set_text(&format!("{e:#}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_commands() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_name("npx", &a(&["-y", "@modelcontextprotocol/server-memory"])),
            "server-memory"
        );
        assert_eq!(
            command_name("uvx", &a(&["mcp-server-fetch"])),
            "mcp-server-fetch"
        );
        assert_eq!(
            command_name("/opt/tools/my-mcp", &a(&["--stdio"])),
            "my-mcp"
        );
        assert_eq!(
            command_name("npx", &a(&["-y", "some-pkg@1.2.0"])),
            "some-pkg"
        );
        assert_eq!(
            command_name("python3", &a(&["/home/me/mcp/notes-mcp/server.py"])),
            "notes-mcp"
        );
    }

    #[test]
    fn args_round_trip() {
        let a = vec!["-m".to_string(), "my server".into(), "".into(), "x".into()];
        assert_eq!(split_args(&join_args(&a)), a);
        assert_eq!(split_args("  a  b "), vec!["a", "b"]);
    }
}
