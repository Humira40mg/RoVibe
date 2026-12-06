//! "MCP Control" page (plan §3.5, §6.4): the servers of RoVibe's own gateway, whether they run, their tools
//! and logs, free GPU memory, and adding a server from a folder (detect, review, test, save). Your other MCP
//! tools (another gateway, Claude Code's own list) are never read or changed here.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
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
}

fn clock(t: i64) -> String {
    glib::DateTime::from_unix_local(t)
        .and_then(|d| d.format("%H:%M"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

fn gpu_text(v: &serde_json::Value) -> String {
    match (v["free_gb"].as_f64(), v["total_gb"].as_f64()) {
        (Some(f), Some(t)) => format!("GPU: {f} GB free of {t} GB"),
        _ => format!("GPU: {}", v.as_str().unwrap_or("unknown")),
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
        let title = gtk::Label::new(Some("RoVibe gateway"));
        title.add_css_class("title-3");
        title.set_xalign(0.0);
        let gpu = gtk::Label::new(Some("GPU: …"));
        gpu.add_css_class("dim-label");
        gpu.set_hexpand(true);
        gpu.set_xalign(1.0);
        let add = gtk::Button::with_label("Add MCP server…");
        add.add_css_class("suggested-action");
        add.set_tooltip_text(Some(
            "Pick a folder: RoVibe reads or proposes its manifest, tests it, then registers it",
        ));
        let free = gtk::Button::with_label("Free VRAM");
        free.set_tooltip_text(Some(
            "Stop every GPU-heavy server started by any agent's gateway (they restart on their next call)",
        ));
        let refresh = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh.set_tooltip_text(Some("Refresh"));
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

        let help = gtk::Label::new(Some(
            "Agents reach these servers through one MCP entry, `rovibe gateway` (see docs/GATEWAY.md). A server \
             starts on the first call of one of its tools and stops after the idle delay; Stop ends it now, the \
             gateway starts it again when needed. Remove only unregisters the folder: its files are never \
             touched.",
        ));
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

        let page = Rc::new(McpPage {
            root: scroll.upcast(),
            ctx,
            toast,
            list,
            gpu,
            summary,
            testing: RefCell::new(vec![]),
            expanded: Rc::new(RefCell::new(vec![])),
        });
        let p = page.clone();
        refresh.connect_clicked(move |_| {
            p.reload();
            p.refresh_gpu();
        });
        let p = page.clone();
        add.connect_clicked(move |b| p.pick_folder(b));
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
            (0, _) => "No server registered yet. Add one from its folder.".to_string(),
            (n, 0) => format!("{n} server(s) registered, none running."),
            (n, r) => format!("{n} server(s) registered, {r} running process(es)."),
        });
        if all.is_empty() {
            let r = adw::ActionRow::builder()
                .title("No MCP server")
                .subtitle("“Add MCP server…” takes a folder holding a manifest.json, or a Python, Node or Rust MCP project.")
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
                    let rm = gtk::Button::with_label("Remove…");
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
            Some(t) => format!("{} tools", t.len()),
            None => "tools not listed yet".into(),
        });
        if s.gpu {
            bits.push(match s.manifest.vram_mb {
                Some(v) => format!("GPU ~{:.1} GB", v as f64 / 1024.0),
                None => "GPU".into(),
            });
        }
        if !s.generators.is_empty() {
            bits.push(format!(
                "generators: {}{}",
                s.generators.join(", "),
                s.kind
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
            state.set_text("stopped");
            state.add_css_class("dim-label");
        } else {
            let since = mine.iter().map(|i| i.started_at).min().unwrap_or(0);
            state.set_text(&if mine.len() == 1 {
                format!("running since {}", clock(since))
            } else {
                format!("{} running since {}", mine.len(), clock(since))
            });
            state.add_css_class("success");
            state.set_tooltip_text(Some(
                &mine
                    .iter()
                    .map(|i| format!("pid {} (gateway pid {})", i.pid, i.gateway_pid))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ));
        }
        row.add_suffix(&state);

        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        buttons.set_valign(gtk::Align::Center);
        let test = gtk::Button::with_label(if self.testing.borrow().contains(&s.name) {
            "Testing…"
        } else {
            "Test"
        });
        test.set_sensitive(!self.testing.borrow().contains(&s.name));
        test.set_tooltip_text(Some(
            "Start it once (initialize + tools/list, 30 s), list its tools, stop it",
        ));
        let logs = gtk::Button::with_label("Logs");
        let stop = gtk::Button::with_label("Stop");
        stop.set_visible(!mine.is_empty());
        stop.set_tooltip_text(Some(
            "Stop it now; the gateway starts it again on the next call",
        ));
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
            row.add_row(&detail("Description", &s.manifest.description));
        }
        let cmd = std::iter::once(s.manifest.command.clone())
            .chain(s.manifest.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        row.add_row(&detail("Command", &cmd));
        if let Some(t) = &tools {
            let names: Vec<&str> = t.iter().filter_map(|x| x["name"].as_str()).collect();
            row.add_row(&detail("Tools", &names.join(", ")));
        }
        let rm_row = adw::ActionRow::builder()
            .title("Unregister")
            .subtitle("Removes it from RoVibe's gateway only; the folder and its files stay.")
            .build();
        let rm = gtk::Button::with_label("Remove…");
        rm.set_valign(gtk::Align::Center);
        rm.add_css_class("destructive-action");
        let me = self.clone();
        let name = s.name.clone();
        rm.connect_clicked(move |b| me.confirm_remove(b, &name));
        rm_row.add_suffix(&rm);
        row.add_row(&rm_row);
        row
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
            Ok(v) if v.is_empty() => (self.toast)("No GPU-heavy server was running"),
            Ok(v) => {
                let names: Vec<&str> = v.iter().map(|i| i.server.as_str()).collect();
                (self.toast)(&format!("Stopped {}", names.join(", ")));
                let ctx = self.ctx.borrow();
                let _ = rovibe_core::journal::log(
                    &ctx.db,
                    "user",
                    None,
                    "gateway.free_vram",
                    &serde_json::json!({ "stopped": names }),
                );
            }
            Err(e) => (self.toast)(&format!("Cannot free VRAM: {e:#}")),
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
                    (self.toast)(&format!("Cannot stop {}: {e:#}", i.server));
                    return;
                }
            }
        }
        if let Some(i) = inst.first() {
            (self.toast)(&format!("Stopped {}", i.server));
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
                    message: "the test thread stopped".into(),
                    stderr: String::new(),
                })
            });
            me.testing.borrow_mut().retain(|n| n != &s.name);
            match &r {
                Ok(p) => {
                    mcp_setup::write_cache(&paths, &s.name, &p.tools, p.instructions.as_deref());
                    (me.toast)(&format!(
                        "{}: {} tools, answered in {}",
                        s.name,
                        p.tools.len(),
                        duration(p.elapsed_ms)
                    ));
                }
                Err(e) => {
                    let parent = parent_of(&me.list);
                    text_dialog(
                        &parent,
                        &format!("Test of {} failed", s.name),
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
                "(empty log)"
            } else {
                &text
            },
        );
    }

    fn confirm_remove(self: &Rc<Self>, b: &gtk::Button, key: &str) {
        let d = adw::AlertDialog::new(
            Some(&format!("Unregister « {key} »?")),
            Some(
                "Agents will no longer see its tools through RoVibe's gateway. Its folder and files are not touched.",
            ),
        );
        d.add_responses(&[("cancel", "Cancel"), ("remove", "Unregister")]);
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
                Ok(e) => (me.toast)(&format!("Unregistered {} (files untouched)", e.folder)),
                Err(e) => (me.toast)(&format!("{e:#}")),
            }
            me.refresh();
        });
        d.present(Some(&parent_of(b)));
    }

    fn pick_folder(self: &Rc<Self>, b: &gtk::Button) {
        let fd = gtk::FileDialog::builder()
            .title("Folder of the MCP server")
            .modal(true)
            .build();
        let me = self.clone();
        let parent = parent_of(b);
        let win = parent.clone().downcast::<gtk::Window>().ok();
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
fn split_args(s: &str) -> Vec<String> {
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

fn join_args(a: &[String]) -> String {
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
    "dispo: started on demand",
    "auto: tools listed upfront",
    "direct: not served by the gateway",
];

impl AddDialog {
    fn show(page: Rc<McpPage>, parent: &gtk::Widget, folder: PathBuf, found: Detected) {
        let m = &found.manifest;
        let entry = |title: &str, text: &str| {
            let e = adw::EntryRow::builder().title(title).build();
            e.set_text(text);
            e
        };
        let name = entry("Name", &m.name);
        let description = entry("Description", &m.description);
        let command = entry(
            "Command (relative to the folder, ~/…, or a program on the PATH)",
            &m.command,
        );
        let args = entry("Arguments (quote those with spaces)", &join_args(&m.args));
        let env = entry(
            "Environment (KEY=value; KEY2=value)",
            &m.env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        );
        let vram = entry(
            "VRAM estimate in MB (empty: no GPU)",
            &m.vram_mb.map(|v| v.to_string()).unwrap_or_default(),
        );
        let mode = adw::ComboRow::builder()
            .title("Mode")
            .model(&gtk::StringList::new(&MODE_LABELS))
            .build();
        let generators = entry("Generator tools, comma-separated (optional)", "");
        let kind = entry(
            "Asset kind they produce: sfx, music, voice, model… (optional)",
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
        let manifest_group = adw::PreferencesGroup::builder()
            .title(if found.kind == "manifest" {
                "manifest.json"
            } else {
                "Proposed manifest.json (written on save)"
            })
            .build();
        for r in [&name, &description, &command, &args, &env, &vram] {
            manifest_group.add(r);
        }
        let reg = adw::PreferencesGroup::builder()
            .title("In RoVibe's gateway")
            .build();
        reg.add(&mode);
        reg.add(&generators);
        reg.add(&kind);

        let result = gtk::Label::new(Some(
            "Test it before saving: RoVibe starts it once, asks for its tools, and stops it (30 s at most).",
        ));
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
        let test = gtk::Button::with_label("Test");
        let save = gtk::Button::with_label("Save and register");
        save.add_css_class("suggested-action");
        save.set_sensitive(false);
        let save_anyway = gtk::Button::with_label("Save without a passing test");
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
        body.append(&manifest_group);
        body.append(&reg);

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
            .title("Add an MCP server")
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
        dialog.present(Some(parent));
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
                .ok_or_else(|| format!("environment: « {part} » is not KEY=value"))?;
            env.insert(k.trim().to_string(), v.trim().to_string());
        }
        let vram = self.vram.text();
        let vram_mb = if vram.trim().is_empty() {
            None
        } else {
            Some(
                vram.trim()
                    .parse::<u64>()
                    .map_err(|_| "VRAM: a number of MB".to_string())?,
            )
        };
        let name = rovibe_core::util::slugify(self.name.text().as_str());
        if name.is_empty() {
            return Err("a name is needed".into());
        }
        if self.command.text().trim().is_empty() {
            return Err("a command is needed".into());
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
        self.result.set_text("Starting it…");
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
                    message: "the test thread stopped".into(),
                    stderr: String::new(),
                })
            });
            me.spinner.stop();
            me.spinner.set_visible(false);
            me.test.set_sensitive(true);
            match r {
                Ok(p) => {
                    me.result.set_text(&format!(
                        "✓ {} answered in {} with {} tools.",
                        p.server,
                        duration(p.elapsed_ms),
                        p.tools.len()
                    ));
                    me.tools.set_text(&p.tool_names().join(", "));
                    me.save_anyway.set_visible(false);
                    *me.passed.borrow_mut() = Some((m, p));
                }
                Err(e) => {
                    me.result.set_text(&format!("✗ {e}"));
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
                (self.page.toast)(&format!("« {} » registered in RoVibe's gateway", s.name));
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
    fn args_round_trip() {
        let a = vec!["-m".to_string(), "my server".into(), "".into(), "x".into()];
        assert_eq!(split_args(&join_args(&a)), a);
        assert_eq!(split_args("  a  b "), vec!["a", "b"]);
    }
}
