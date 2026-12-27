//! Main window: sidebar (games and their terminals), tabbed main area, permanent status bar.
//!
//! ```text
//! ┌ header: [logo][env ▾]   Agents | Assets | Stats | Studio & locks | MCP Control  [avatar][≡] ┐
//! │ sidebar: games ▸ terminals │ page                                                         │
//! ├ status bar: env · Studio holder · GPU holder · queue ─────────────────────────────────────┤
//! ```

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::{Ctx, games};

use crate::assets_page::AssetsPage;
use crate::blender_page::BlenderPage;
use crate::dialogs::{self, Shared};
use crate::health_page::HealthPage;
use crate::library_page::{LibraryActions, LibraryPage};
use crate::mcp_page::McpPage;
use crate::memory_page::MemoryPage;
use crate::palette::{Command, Palette};
use crate::stats_page::StatsPage;
use crate::studio_page::{StudioAction, StudioPage, run_rovibe};
use crate::team_page::{TeamActions, TeamPage};
use crate::terminals::Terminals;
use crate::today_page::TodayPage;
use rovibe_core::locks::Resource;

enum SideRow {
    Game(String),
    Terminal(vte::Terminal),
    Agent(i64),
    /// A game's "Archived" fold (its slug).
    Archived(String),
    /// An employee of the game's team (game slug, employee slug).
    Member(String, String),
    /// The "Archived games" fold at the bottom.
    GamesFold,
    /// An archived game (in the open fold).
    ArchivedGame(String),
}

pub struct App {
    pub window: adw::ApplicationWindow,
    ctx: Shared,
    terminals: Terminals,
    /// Tabs ↔ tiles (every open session side by side).
    tile_button: gtk::ToggleButton,
    palette: Palette,
    stack: adw::ViewStack,
    agents_stack: gtk::Stack,
    sidebar: gtk::ListBox,
    side_rows: RefCell<Vec<SideRow>>,
    env_model: gtk::StringList,
    env_drop: gtk::DropDown,
    syncing_env: Cell<bool>,
    rebuilding_sidebar: Cell<bool>,
    /// A game's menu is open: rebuilding the sidebar now would close it (done when it closes).
    side_menu_open: Cell<bool>,
    /// The game whose team the sidebar lists (the selected one).
    shown_team: RefCell<Option<String>>,
    /// The "Archived games" fold is open.
    games_fold_open: Cell<bool>,
    side_stale: Cell<bool>,
    /// Games whose "Archived" fold is open (closed by default).
    archive_open: RefCell<HashSet<String>>,
    selected_game: RefCell<Option<String>>,
    status_env: gtk::Label,
    status_studio: gtk::Label,
    status_gpu: gtk::Label,
    status_queue: gtk::Label,
    status_voice: gtk::Label,
    toasts: adw::ToastOverlay,
    studio: StudioPage,
    assets: Rc<AssetsPage>,
    memory: Rc<MemoryPage>,
    team: Rc<TeamPage>,
    /// Actions that only make sense on the screens (tiles, layouts).
    tile_actions: RefCell<Vec<gio::SimpleAction>>,
    _library: Rc<LibraryPage>,
    stats: Rc<StatsPage>,
    mcp: Rc<McpPage>,
    blender: Rc<BlenderPage>,
    _health: Rc<HealthPage>,
    _today: Rc<TodayPage>,
    /// The page last shown in each group, so a group tab goes back to it.
    group_last: Rc<RefCell<[&'static str; 4]>>,
    /// Library state shown by the Assets page (count, last change), to reload it only when it changed.
    assets_sig: Cell<(i64, i64, i64)>,
    /// A refresh is already scheduled (debounce of database change events, or the minute tick).
    refresh_pending: Cell<bool>,
    tick_pending: Cell<bool>,
    reaping: Cell<bool>,
    /// Agents shown in the sidebar (count, last change), to rebuild it only when they changed.
    agents_sig: Cell<(i64, i64)>,
    /// `rovibe agent sync` is running / the 10 s sync tick is scheduled.
    syncing_agents: Cell<bool>,
    agent_tick: Cell<bool>,
    _db_monitors: Vec<gio::FileMonitor>,
    /// The question before a multiplayer test, over the user's windows.
    ask_popup: std::cell::OnceCell<Rc<crate::ask_popup::AskPopup>>,
}

const PAGES: [(&str, &str, &str); 10] = [
    ("team", tr_noop!("Team"), "system-users-symbolic"),
    ("today", tr_noop!("Today"), "x-office-calendar-symbolic"),
    ("stats", tr_noop!("Stats"), "x-office-spreadsheet-symbolic"),
    ("memory", tr_noop!("Memory"), "x-office-document-symbolic"),
    (
        "library",
        tr_noop!("Library"),
        "accessories-dictionary-symbolic",
    ),
    ("assets", tr_noop!("Assets"), "folder-pictures-symbolic"),
    (
        "blender",
        tr_noop!("Blender"),
        "applications-graphics-symbolic",
    ),
    (
        "studio",
        tr_noop!("Studio & locks"),
        "system-lock-screen-symbolic",
    ),
    ("mcp", tr_noop!("MCP Control"), "network-server-symbolic"),
    ("health", tr_noop!("Health"), "emblem-ok-symbolic"),
];

/// The header shows four groups; the pages of the active group sit next to them.
const GROUPS: [(&str, &str, &[&str]); 4] = [
    ("office", tr_noop!("Office"), &["team", "today"]),
    ("game", tr_noop!("Game"), &["stats", "memory"]),
    (
        "resources",
        tr_noop!("Resources"),
        &["library", "assets", "blender"],
    ),
    (
        "workshop",
        tr_noop!("Workshop"),
        &["studio", "mcp", "health"],
    ),
];

fn group_of(page: &str) -> Option<usize> {
    GROUPS
        .iter()
        .position(|(_, _, pages)| pages.contains(&page))
}

// French AZERTY keyboards type digits with Shift: register the unshifted symbols too.
const AZERTY_DIGITS: [&str; 9] = [
    "ampersand",
    "eacute",
    "quotedbl",
    "apostrophe",
    "parenleft",
    "minus",
    "egrave",
    "underscore",
    "ccedilla",
];

fn placeholder(title: &str, text: &str, icon: &str) -> gtk::Widget {
    adw::StatusPage::builder()
        .title(title)
        .description(text)
        .icon_name(icon)
        .build()
        .upcast()
}

impl App {
    pub fn build(app: &adw::Application) -> anyhow::Result<Rc<App>> {
        let ctx: Shared = Rc::new(RefCell::new(Ctx::open()?));
        rovibe_core::i18n::set_language(&ctx.borrow().config.ui.language);
        crate::dictate::init(ctx.clone());

        // Header: environment picker, page switcher, menu.
        let stack = adw::ViewStack::new();
        // A small window: each page is as narrow as it can be, not as the widest one.
        stack.set_hhomogeneous(false);
        // The pages as pill tabs (filled below, once the pages exist).
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        tabs.add_css_class("rv-tabs");
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&tabs));
        let env_model = gtk::StringList::new(&[]);
        let env_drop = gtk::DropDown::builder()
            .model(&env_model)
            .tooltip_text(tr!("Environment"))
            .build();
        header.pack_start(&crate::account_button::logo());
        header.pack_start(&env_drop);
        let menu = gio::Menu::new();
        menu.append(Some(tr!("Command palette")), Some("app.palette"));
        menu.append(Some(tr!("Add or import a game…")), Some("app.add-game"));
        menu.append(Some(tr!("Agent settings…")), Some("app.agent-settings"));
        menu.append(Some(tr!("Settings (language)…")), Some("app.settings"));
        menu.append(Some(tr!("New environment…")), Some("app.add-env"));
        menu.append(Some(tr!("API keys…")), Some("app.api-keys"));
        menu.append(Some(tr!("Discord bot…")), Some("app.discord"));
        menu.append(Some(tr!("Publish to players…")), Some("app.publish"));
        menu.append(Some(tr!("Back up now")), Some("app.backup"));
        menu.append(Some(tr!("Quit")), Some("app.quit"));
        let menu_button = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&menu)
            .build();
        header.pack_end(&menu_button);
        header.pack_end(&crate::account_button::AccountButton::new(ctx.clone()).button);
        let tile_button = gtk::ToggleButton::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("view-grid-symbolic")
                    .label(tr!("Side by side"))
                    .build(),
            )
            .tooltip_text(tr!("Show every open session side by side (Ctrl+Shift+G)"))
            .build();
        let layout_menu = gio::Menu::new();
        for (label, target) in [
            (tr!("Grid (balanced)"), "grid"),
            (tr!("Columns"), "columns"),
            (tr!("Rows"), "rows"),
        ] {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(Some("app.tile-layout"), Some(&target.to_variant()));
            layout_menu.append_item(&item);
        }
        let layout_button = gtk::MenuButton::builder()
            .menu_model(&layout_menu)
            .tooltip_text(tr!(
                "Layout of the tiles (drag between tiles to resize them)"
            ))
            .build();
        let tile_group = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tile_group.add_css_class("linked");
        tile_group.append(&tile_button);
        tile_group.append(&layout_button);

        // Agents page: terminals, or a hint when there is none.
        let terminals = Terminals::new();
        let agents_stack = gtk::Stack::new();
        agents_stack.add_named(
            &placeholder(
                tr!("No screen open"),
                tr!("Click an employee's computer in the office to see their CLI here, live; closing \
                 the tab leaves them working.\nCtrl+Shift+T opens a shell in the game's folder."),
                "utilities-terminal-symbolic",
            ),
            Some("empty"),
        );
        agents_stack.add_named(&terminals.root, Some("tabs"));
        // The Studio page's buttons reach the App once it exists.
        let app_cell: Rc<RefCell<std::rc::Weak<App>>> = Rc::new(RefCell::new(std::rc::Weak::new()));
        let cell = app_cell.clone();
        let studio = StudioPage::new(Rc::new(move |a| {
            if let Some(app) = cell.borrow().upgrade() {
                app.studio_action(a);
            }
        }));
        let cell = app_cell.clone();
        let assets = AssetsPage::new(
            ctx.clone(),
            Rc::new(move |m: &str| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.toast(m);
                }
            }),
        );
        let cell = app_cell.clone();
        let memory = MemoryPage::new(
            ctx.clone(),
            Rc::new(move |m: &str| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.toast(m);
                }
            }),
        );
        let team = {
            let (t, s, o) = (app_cell.clone(), app_cell.clone(), app_cell.clone());
            let (a, seen) = (app_cell.clone(), app_cell.clone());
            TeamPage::new(
                ctx.clone(),
                TeamActions {
                    toast: Rc::new(move |m: &str| {
                        if let Some(app) = t.borrow().upgrade() {
                            app.toast(m);
                        }
                    }),
                    start: Rc::new(move |req, done| {
                        if let Some(app) = s.borrow().upgrade() {
                            app.start_agent(req, done);
                        }
                    }),
                    open_agent: Rc::new(move |id| {
                        if let Some(app) = o.borrow().upgrade() {
                            app.open_agent(id);
                        }
                    }),
                    open_assets: Rc::new(move || {
                        if let Some(app) = a.borrow().upgrade() {
                            app.stack.set_visible_child_name("assets");
                        }
                    }),
                    seen: Rc::new(move || {
                        if let Some(app) = seen.borrow().upgrade() {
                            app.refresh_sidebar();
                        }
                    }),
                },
            )
        };
        // The employees' screens (the terminals) live in the Team page.
        team.set_screens(agents_stack.upcast_ref(), tile_group.upcast_ref());
        let cell = app_cell.clone();
        let library = LibraryPage::new(
            ctx.clone(),
            LibraryActions {
                toast: Rc::new(move |m: &str| {
                    if let Some(app) = cell.borrow().upgrade() {
                        app.toast(m);
                    }
                }),
            },
        );
        let cell = app_cell.clone();
        let ask_cell = app_cell.clone();
        let stats = StatsPage::new(
            ctx.clone(),
            Rc::new(move |m: &str| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.toast(m);
                }
            }),
            Rc::new(move |game: String, task: String| {
                if let Some(app) = ask_cell.borrow().upgrade() {
                    let req = dialogs::AgentRequest {
                        game,
                        task,
                        name: Some("Stats analysis".into()),
                        model: None,
                        permission_mode: None,
                        employee: None,
                        mission: None,
                        chat: false,
                        open: true,
                        checks: vec![],
                    };
                    app.start_agent(req, Rc::new(|_| {}));
                }
            }),
        );
        let cell = app_cell.clone();
        let mcp = McpPage::new(
            ctx.clone(),
            Rc::new(move |m: &str| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.toast(m);
                }
            }),
        );
        let cell = app_cell.clone();
        let blender = BlenderPage::new(
            ctx.clone(),
            Rc::new(move |m: &str| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.toast(m);
                }
            }),
        );
        {
            let cell = app_cell.clone();
            assets.set_view_3d(Rc::new(move |f: std::path::PathBuf| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.stack.set_visible_child_name("blender");
                    app.blender.view_file(f);
                }
            }));
        }
        let cell = app_cell.clone();
        let health = HealthPage::new(
            ctx.clone(),
            Rc::new(move |m: &str| {
                if let Some(app) = cell.borrow().upgrade() {
                    app.toast(m);
                }
            }),
        );
        let today = TodayPage::new(ctx.clone());
        for (name, title, icon) in PAGES.iter() {
            let child: gtk::Widget = match *name {
                "studio" => studio.root.clone(),
                "assets" => assets.root.clone(),
                "memory" => memory.root.clone(),
                "team" => team.root.clone(),
                "library" => library.root.clone(),
                "stats" => stats.root.clone(),
                "blender" => blender.root.clone(),
                "health" => health.root.clone(),
                "today" => today.root.clone(),
                _ => mcp.root.clone(),
            };
            stack.add_titled_with_icon(&child, Some(name), rovibe_core::i18n::tr(title), icon);
        }
        let group_last: Rc<RefCell<[&'static str; 4]>> =
            Rc::new(RefCell::new(GROUPS.map(|(_, _, pages)| pages[0])));
        {
            // Group tabs, then the pages of the active group as a smaller switcher.
            let mut first: Option<gtk::ToggleButton> = None;
            let mut group_buttons = vec![];
            for (gi, (_, title, _)) in GROUPS.iter().enumerate() {
                let b = gtk::ToggleButton::with_label(rovibe_core::i18n::tr(title));
                b.add_css_class("rv-tab");
                if let Some(f) = &first {
                    b.set_group(Some(f));
                } else {
                    first = Some(b.clone());
                }
                let st = stack.clone();
                let last = group_last.clone();
                b.connect_toggled(move |b| {
                    if b.is_active() {
                        let page = last.borrow()[gi];
                        if group_of(st.visible_child_name().as_deref().unwrap_or("")) != Some(gi) {
                            st.set_visible_child_name(page);
                        }
                    }
                });
                tabs.append(&b);
                group_buttons.push(b);
            }
            let sub = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            sub.set_margin_start(10);
            sub.set_valign(gtk::Align::Center);
            tabs.append(&sub);
            let mut sub_boxes = vec![];
            let mut page_buttons = vec![];
            for (_, _, pages) in GROUPS.iter() {
                let seg = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                seg.add_css_class("rv-seg");
                seg.add_css_class("rv-subtabs");
                let mut first: Option<gtk::ToggleButton> = None;
                for name in pages.iter() {
                    let title = PAGES
                        .iter()
                        .find(|(n, _, _)| n == name)
                        .map(|(_, t, _)| *t)
                        .unwrap_or(name);
                    let b = gtk::ToggleButton::with_label(rovibe_core::i18n::tr(title));
                    if let Some(f) = &first {
                        b.set_group(Some(f));
                    } else {
                        first = Some(b.clone());
                    }
                    let st = stack.clone();
                    b.connect_toggled(move |b| {
                        if b.is_active() {
                            st.set_visible_child_name(name);
                        }
                    });
                    seg.append(&b);
                    page_buttons.push((*name, b));
                }
                seg.set_visible(false);
                sub.append(&seg);
                sub_boxes.push(seg);
            }
            let last = group_last.clone();
            let sync = move |st: &adw::ViewStack| {
                let cur = st.visible_child_name();
                let cur = cur.as_deref().unwrap_or("");
                let Some(gi) = group_of(cur) else {
                    return;
                };
                if let Some(p) = GROUPS[gi].2.iter().find(|p| **p == cur) {
                    last.borrow_mut()[gi] = p;
                }
                if !group_buttons[gi].is_active() {
                    group_buttons[gi].set_active(true);
                }
                for (i, seg) in sub_boxes.iter().enumerate() {
                    seg.set_visible(i == gi);
                }
                for (n, b) in &page_buttons {
                    if *n == cur && !b.is_active() {
                        b.set_active(true);
                    }
                }
            };
            sync(&stack);
            stack.connect_visible_child_name_notify(move |st| sync(st));
        }

        // Sidebar.
        let sidebar = gtk::ListBox::new();
        sidebar.add_css_class("navigation-sidebar");
        sidebar.add_css_class("rv-sidebar");
        let side_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&sidebar)
            .build();
        let side_buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        side_buttons.set_margin_start(6);
        side_buttons.set_margin_end(6);
        side_buttons.set_margin_bottom(6);
        side_buttons.add_css_class("rv-side-buttons");
        let add_game = gtk::Button::with_label(tr!("+ Game"));
        add_game.set_action_name(Some("app.add-game"));
        add_game.set_tooltip_text(Some(tr!(
            "Add a game: new, already on Roblox, a place file or your folders (Ctrl+Shift+N)"
        )));
        add_game.set_hexpand(true);
        side_buttons.append(&add_game);
        let recruit = gtk::Button::with_label(tr!("+ Recruit"));
        recruit.set_action_name(Some("app.recruit"));
        recruit.set_tooltip_text(Some(tr!("Hire someone into the selected game's team")));
        recruit.add_css_class("suggested-action");
        recruit.set_hexpand(true);
        side_buttons.append(&recruit);
        let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
        side.add_css_class("rv-side");
        let side_label = gtk::Label::new(Some(&tr!("Games").to_uppercase()));
        side_label.set_xalign(0.0);
        side_label.add_css_class("rv-side-label");
        side.append(&side_label);
        side.append(&side_scroll);
        side.append(&side_buttons);
        side.set_width_request(220);

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .start_child(&side)
            .end_child(&stack)
            .resize_start_child(false)
            .shrink_start_child(false)
            .position(240)
            .build();

        // Palette overlay above everything.
        let palette = Palette::new();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&paned));
        overlay.add_overlay(&palette.root);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&overlay));

        // Status bar.
        let status = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status.add_css_class("rv-statusbar");
        let mk = || {
            let l = gtk::Label::new(None);
            l.set_xalign(0.0);
            l
        };
        let (status_env, status_studio, status_gpu, status_queue, status_voice) =
            (mk(), mk(), mk(), mk(), mk());
        for l in [
            &status_env,
            &status_studio,
            &status_gpu,
            &status_queue,
            &status_voice,
        ] {
            status.append(l);
        }
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        status.append(&spacer);
        let hint = gtk::Label::new(Some(tr!("Ctrl+Shift+K: commands")));
        hint.add_css_class("dim-label");
        status.append(&hint);

        let view = adw::ToolbarView::new();
        view.add_top_bar(&header);
        view.add_top_bar(&crate::theme::stripes());
        view.set_content(Some(&toasts));
        view.add_bottom_bar(&status);

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("RoVibe")
            .default_width(1280)
            .default_height(800)
            .content(&view)
            .build();
        // For screenshots of narrow (tiled) windows: ROVIBE_WINDOW_SIZE=944x1019.
        if let Some((w, h)) = std::env::var("ROVIBE_WINDOW_SIZE")
            .ok()
            .and_then(|v| {
                v.split_once('x')
                    .map(|(w, h)| (w.parse().ok(), h.parse().ok()))
            })
            .and_then(|(w, h)| Some((w?, h?)))
        {
            window.set_default_size(w, h);
        }

        // Agents change the database from other processes: watch its files (inotify, no polling).
        let db_monitors: Vec<gio::FileMonitor> = {
            let db = ctx.borrow().paths.db_file();
            let wal = db.with_file_name(format!(
                "{}-wal",
                db.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("rovibe.db")
            ));
            [db, wal]
                .iter()
                .filter_map(|p| {
                    gio::File::for_path(p)
                        .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                        .ok()
                })
                .collect()
        };

        let a = Rc::new(App {
            window,
            ctx,
            terminals,
            tile_button,
            palette,
            stack,
            agents_stack,
            sidebar,
            side_rows: RefCell::default(),
            env_model,
            env_drop,
            syncing_env: Cell::new(false),
            rebuilding_sidebar: Cell::new(false),
            side_menu_open: Cell::new(false),
            shown_team: RefCell::default(),
            // Screenshots: ROVIBE_GAMES_FOLD=1 opens the archived games.
            games_fold_open: Cell::new(std::env::var_os("ROVIBE_GAMES_FOLD").is_some()),
            side_stale: Cell::new(false),
            archive_open: RefCell::default(),
            selected_game: RefCell::default(),
            status_env,
            status_studio,
            status_gpu,
            status_queue,
            status_voice,
            toasts,
            studio,
            assets,
            memory,
            team,
            tile_actions: RefCell::default(),
            _library: library,
            stats,
            mcp,
            blender,
            _health: health,
            _today: today,
            group_last,
            assets_sig: Cell::new((-1, -1, -1)),
            refresh_pending: Cell::new(false),
            tick_pending: Cell::new(false),
            reaping: Cell::new(false),
            agents_sig: Cell::new((-1, -1)),
            syncing_agents: Cell::new(false),
            agent_tick: Cell::new(false),
            _db_monitors: db_monitors,
            ask_popup: Default::default(),
        });
        *app_cell.borrow_mut() = Rc::downgrade(&a);
        a.assets.set_window(&a.window);
        a.memory.set_window(&a.window);
        for m in &a._db_monitors {
            let me = Rc::downgrade(&a);
            m.connect_changed(move |_, _, _, _| {
                if let Some(me) = me.upgrade() {
                    me.refresh_soon();
                }
            });
        }
        a.wire(app);
        a.refresh();
        a.retire_old_agents();
        a.video_editor();
        // Measurement hook (scripts/measure.sh without xdotool): open N terminals at start.
        // A count, or game slugs (comma-separated): one shell each.
        if let Ok(v) = std::env::var("ROVIBE_OPEN_TERMINALS") {
            match v.parse::<usize>() {
                Ok(n) => (0..n.min(9)).for_each(|_| a.new_terminal(None)),
                Err(_) => v
                    .split(',')
                    .take(9)
                    .for_each(|g| a.new_terminal(Some(g.trim().to_string()))),
            }
        }
        // Same: open agents' sessions at start (comma-separated ids), and the New agent dialog.
        if let Ok(ids) = std::env::var("ROVIBE_OPEN_AGENTS") {
            for id in ids.split(',').filter_map(|s| s.trim().parse::<i64>().ok()) {
                a.open_agent(id);
            }
        }
        // Same, for screenshots: open the "Archived" fold of these games (comma-separated slugs).
        if let Ok(v) = std::env::var("ROVIBE_OPEN_ARCHIVED") {
            a.archive_open
                .borrow_mut()
                .extend(v.split(',').map(|s| s.trim().to_string()));
            a.refresh_sidebar();
        }
        if std::env::var_os("ROVIBE_NEW_AGENT_DIALOG").is_some() {
            a.new_agent_form();
        }
        if std::env::var_os("ROVIBE_AGENT_SETTINGS").is_some() {
            a.agent_settings();
        }
        if std::env::var_os("ROVIBE_SETTINGS_DIALOG").is_some() {
            a.settings();
        }
        if std::env::var_os("ROVIBE_DISCORD_DIALOG").is_some() {
            a.discord_settings();
        }
        // Same, for screenshots: start on a page (agents, assets, stats, studio, mcp).
        if let Ok(slug) = std::env::var("ROVIBE_MISSION_DIALOG") {
            // After the team page has read the employees.
            let team = a.team.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                team.show_mission_dialog(&slug)
            });
        }
        if let Ok(slug) = std::env::var("ROVIBE_EMPLOYEE_MENU") {
            let team = a.team.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(2000), move || {
                team.show_employee_menu(&slug)
            });
        }
        // Screenshots: an employee's newest report (ROVIBE_REPORT=<employee>), or their pile (<employee>/).
        if let Ok(slug) = std::env::var("ROVIBE_REPORT") {
            let team = a.team.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                team.show_report(&slug)
            });
        }
        if let Ok(slug) = std::env::var("ROVIBE_LEARNED") {
            let team = a.team.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                team.show_learned(&slug)
            });
        }
        if let Ok(slug) = std::env::var("ROVIBE_CHAT") {
            let team = a.team.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                team.show_chat(&slug)
            });
        }
        if let Ok(p) = std::env::var("ROVIBE_PAGE") {
            if PAGES.iter().any(|(n, _, _)| *n == p) {
                a.stack.set_visible_child_name(&p);
            } else if p == "agents" || p == "screens" {
                a.show_screens();
            }
        }
        if std::env::var("ROVIBE_MCP_TAB").as_deref() == Ok("claude") {
            a.stack.set_visible_child_name("mcp");
            a.mcp.show_claude_tab();
        }
        if let Ok(f) = std::env::var("ROVIBE_MCP_ADD") {
            a.stack.set_visible_child_name("mcp");
            a.mcp.add_dialog(a.window.upcast_ref(), f.into());
        }
        // Screenshots: an employee's profile (ROVIBE_TEAM_PROFILE) or messaging window (ROVIBE_TEAM_CHAT).
        for (var, chat) in [("ROVIBE_TEAM_PROFILE", false), ("ROVIBE_TEAM_CHAT", true)] {
            if let Ok(slug) = std::env::var(var) {
                let me = a.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
                    me.stack.set_visible_child_name("team");
                    if chat {
                        me.team.talk_to(&slug);
                    } else {
                        me.team.show_profile(&slug);
                    }
                });
            }
        }
        // Screenshots: a mission's report (ROVIBE_MISSION_REPORT=<employee>/<mission>).
        if let Ok(v) = std::env::var("ROVIBE_MISSION_REPORT") {
            if let Some((slug, m)) = v.split_once('/') {
                let (me, slug, m) = (a.clone(), slug.to_string(), m.to_string());
                glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
                    me.stack.set_visible_child_name("team");
                    me.team.show_mission_report(&slug, &m);
                });
            }
        }
        // Screenshots: recruiting as a clone of an employee.
        if let Ok(slug) = std::env::var("ROVIBE_TEAM_CLONE") {
            let me = a.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
                me.stack.set_visible_child_name("team");
                me.team.clone_dialog(&slug);
            });
        }
        if let Ok(n) = std::env::var("ROVIBE_MEMORY_NOTE") {
            a.memory.open_note(&n);
        }
        a.stats.update_modules();
        crate::blender_page::autostart(&a.ctx);
        // The bridge RoVibe's Studio plugin talks to (its "Ask your team" panel works while RoVibe runs).
        {
            let cfg = a.ctx.borrow().config.clone();
            std::thread::spawn(move || {
                let exe = crate::studio_page::rovibe_bin();
                if let Err(e) = rovibe_core::studiobridge::ensure_running(&cfg, &exe) {
                    eprintln!("rovibe: the Studio bridge did not start: {e:#}");
                }
            });
        }
        let _ = a.ask_popup.set(crate::ask_popup::install(&a.ctx));
        // The Discord bot runs while the window is open (docs/DISCORD.md).
        crate::discord::start_if_enabled(&a.ctx);
        if let Ok(f) = std::env::var("ROVIBE_BLENDER_VIEW") {
            a.stack.set_visible_child_name("blender");
            a.blender.view_file(f.into());
        }
        if std::env::var_os("ROVIBE_TILED").is_some() {
            a.tile_button.set_active(true);
        }
        if let Ok(slug) = std::env::var("ROVIBE_EDIT_GAME") {
            a.edit_game(slug);
        }
        if let Ok(slug) = std::env::var("ROVIBE_GDD_GAME") {
            // Screenshot hook: over the main window once it is shown.
            let me = a.clone();
            glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
                me.game_gdd(slug)
            });
        }
        if std::env::var_os("ROVIBE_ADD_GAME_DIALOG").is_some() {
            WidgetExt::activate_action(&a.window, "app.add-game", None).unwrap_or_default();
        }
        if std::env::var_os("ROVIBE_PUBLISH_DIALOG").is_some() {
            a.publish();
        }
        if std::env::var_os("ROVIBE_API_KEYS_DIALOG").is_some() {
            a.stack.set_visible_child_name("stats");
            a.stats.key_dialog();
        }
        Ok(a)
    }

    /// The window closes: the question on screen goes with it.
    pub fn close_question(&self) {
        if let Some(p) = self.ask_popup.get() {
            p.close();
        }
    }

    fn wire(self: &Rc<Self>, app: &adw::Application) {
        {
            let put = Rc::downgrade(self);
            let tst = Rc::downgrade(self);
            crate::ptt::install(
                &self.window,
                self.ctx.clone(),
                self.status_voice.clone(),
                Rc::new(move |text: &str| {
                    let Some(me) = put.upgrade() else { return };
                    if crate::dictate::into_focus(&me.window, text) {
                        return;
                    }
                    match me.terminals.current() {
                        Some(t) => {
                            vte::prelude::TerminalExt::feed_child(&t, text.as_bytes());
                            t.grab_focus();
                        }
                        None => {
                            me.window.clipboard().set_text(text);
                            me.toast(tr!("Dictated text copied (no terminal open)"));
                        }
                    }
                }),
                Rc::new(move |m: &str| {
                    if let Some(me) = tst.upgrade() {
                        me.toast(m);
                    }
                }),
            );
        }
        let me = Rc::downgrade(self);
        self.stack.connect_visible_child_name_notify(move |st| {
            if let Some(me) = me.upgrade()
                && st.visible_child_name().as_deref() == Some("mcp")
            {
                me.mcp.reload();
                me.mcp.refresh_gpu();
            }
        });
        let me = self.clone();
        self.terminals.connect_changed(move || {
            me.agents_stack
                .set_visible_child_name(if me.terminals.count() == 0 {
                    "empty"
                } else {
                    "tabs"
                });
            let can = me.terminals.count() >= 2 || me.terminals.is_tiled();
            me.tile_button.set_sensitive(can);
            if !me.terminals.is_tiled() {
                me.tile_button.set_tooltip_text(Some(if can {
                    tr!("Show every open session side by side (Ctrl+Shift+G)")
                } else {
                    tr!("Open two sessions or more to see them side by side (Ctrl+Shift+G)")
                }));
            }
            me.refresh_sidebar();
        });
        let me = self.clone();
        self.tile_button.connect_toggled(move |b| {
            me.terminals.set_tiled(b.is_active());
            b.set_tooltip_text(Some(if b.is_active() {
                tr!("Back to tabs (Ctrl+Shift+G)")
            } else {
                tr!("Show every open session side by side (Ctrl+Shift+G)")
            }));
        });
        self.tile_button.set_sensitive(false);
        // The tiles button belongs to the screens (Team page, third view).
        let me = Rc::downgrade(self);
        self.stack.connect_visible_child_name_notify(move |_| {
            if let Some(me) = me.upgrade() {
                me.screens_changed();
            }
        });
        let me = Rc::downgrade(self);
        self.team.connect_view_changed(Rc::new(move || {
            if let Some(me) = me.upgrade() {
                me.screens_changed();
            }
        }));
        self.screens_changed();

        // Selecting a game row (mouse or keyboard) makes it the target of new terminals.
        let me = self.clone();
        self.sidebar.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            if me.rebuilding_sidebar.get() {
                return;
            }
            let picked = match me.side_rows.borrow().get(row.index() as usize) {
                Some(SideRow::Game(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            };
            if let Some(s) = picked {
                let s = &s;
                {
                    let changed = me.selected_game.borrow().as_deref() != Some(s.as_str());
                    *me.selected_game.borrow_mut() = Some(s.clone());
                    // Only the selected game shows its team: rebuild (not from inside the signal).
                    if changed && me.shown_team.borrow().as_deref() != Some(s.as_str()) {
                        let me = me.clone();
                        glib::idle_add_local_once(move || me.refresh_sidebar());
                    }
                    me.memory.set_game(Some(s));
                    me.team.set_game(Some(s));
                    me.stats.set_game(Some(s));
                }
            }
        });
        // A game chosen on the Memory page is selected here too.
        let me = Rc::downgrade(self);
        self.memory.connect_game(move |slug| {
            let Some(me) = me.upgrade() else { return };
            let pos = me
                .side_rows
                .borrow()
                .iter()
                .position(|r| matches!(r, SideRow::Game(s) if s == slug));
            if let Some(i) = pos {
                me.sidebar
                    .select_row(me.sidebar.row_at_index(i as i32).as_ref());
            }
        });
        let me = self.clone();
        self.sidebar.connect_row_activated(move |_, row| {
            let i = row.index() as usize;
            let kind = me.side_rows.borrow().get(i).map(|r| match r {
                SideRow::Game(s) => SideRow::Game(s.clone()),
                SideRow::Terminal(t) => SideRow::Terminal(t.clone()),
                SideRow::Agent(id) => SideRow::Agent(*id),
                SideRow::Archived(s) => SideRow::Archived(s.clone()),
                SideRow::Member(g, e) => SideRow::Member(g.clone(), e.clone()),
                SideRow::GamesFold => SideRow::GamesFold,
                SideRow::ArchivedGame(s) => SideRow::ArchivedGame(s.clone()),
            });
            match kind {
                Some(SideRow::Game(slug)) => {
                    // Also when it was selected already: the Memory page may be showing every game.
                    me.memory.pick_game(Some(&slug));
                    *me.selected_game.borrow_mut() = Some(slug);
                }
                Some(SideRow::Terminal(t)) => {
                    me.show_screens();
                    me.terminals.select_terminal(&t);
                }
                Some(SideRow::Agent(id)) => me.open_agent(id),
                Some(SideRow::Archived(slug)) => {
                    {
                        let mut open = me.archive_open.borrow_mut();
                        if !open.remove(&slug) {
                            open.insert(slug);
                        }
                    }
                    // Not from inside the row's own activation.
                    let me = me.clone();
                    glib::idle_add_local_once(move || me.refresh_sidebar());
                }
                Some(SideRow::Member(game, slug)) => {
                    *me.selected_game.borrow_mut() = Some(game.clone());
                    me.team.set_game(Some(&game));
                    me.stack.set_visible_child_name("team");
                    me.team.talk_to(&slug);
                }
                Some(SideRow::GamesFold) => {
                    me.games_fold_open.set(!me.games_fold_open.get());
                    let me = me.clone();
                    glib::idle_add_local_once(move || me.refresh_sidebar());
                }
                Some(SideRow::ArchivedGame(_)) | None => {}
            }
        });

        let me = self.clone();
        self.env_drop.connect_selected_notify(move |d| {
            if me.syncing_env.get() {
                return;
            }
            let name = me.env_model.string(d.selected()).map(|s| s.to_string());
            if let Some(n) = name {
                me.use_env(&n);
            }
        });

        // Re-read config and DB when the window comes back to the front (the CLI or agents may have changed
        // them). Event-driven: nothing is polled while the window sits in the background.
        let me = self.clone();
        self.window.connect_is_active_notify(move |w| {
            if w.is_active() {
                me.reload_from_disk();
            }
        });

        let me = self.clone();
        self.palette.set_provider(move || me.commands());

        self.install_actions(app);
        self.schedule_auto_archive();
        self.schedule_reports();
    }

    fn action(
        self: &Rc<Self>,
        app: &adw::Application,
        name: &str,
        accels: &[&str],
        f: impl Fn(&Rc<App>) + 'static,
    ) {
        let a = gio::SimpleAction::new(name, None);
        let me = self.clone();
        a.connect_activate(move |_, _| f(&me));
        app.add_action(&a);
        if !accels.is_empty() {
            app.set_accels_for_action(&format!("app.{name}"), accels);
        }
    }

    /// `rovibe backup now` in the background (database, config, game memory; libraries per config).
    fn backup_now(self: &Rc<Self>) {
        self.toast(tr!("Backing up…"));
        let me = self.clone();
        run_rovibe(vec!["backup".into(), "now".into()], move |r| match r {
            Ok(v) => me.toast(&tr!(
                "Backup written: {v1} ({v2} MB)",
                v1 = v["archive"].as_str().unwrap_or("?"),
                v2 = format!("{:.1}", v["bytes"].as_f64().unwrap_or(0.0) / 1048576.0)
            )),
            Err(e) => me.toast(&tr!("Backup failed: {e}", e)),
        });
    }

    fn install_actions(self: &Rc<Self>, app: &adw::Application) {
        self.action(app, "api-keys", &[], |a| {
            a.stack.set_visible_child_name("stats");
            a.stats.key_dialog();
        });
        self.action(app, "backup", &[], |a| a.backup_now());
        self.action(app, "palette", &["<Ctrl><Shift>k"], |a| a.palette.toggle());
        self.action(app, "new-terminal", &["<Ctrl><Shift>t"], |a| {
            a.new_terminal(None)
        });
        self.action(app, "close-terminal", &["<Ctrl><Shift>w"], |a| {
            a.terminals.close_current()
        });
        self.action(app, "next-terminal", &["<Ctrl>Page_Down"], |a| {
            a.terminals.cycle(1)
        });
        self.action(app, "prev-terminal", &["<Ctrl>Page_Up"], |a| {
            a.terminals.cycle(-1)
        });
        // Moving between tiles and swapping them (tabs: left/right switch and move tabs). Only on the
        // Agents page: elsewhere these keys select text in fields.
        let mut tile_actions = vec![];
        for (name, mods) in [
            ("tile-focus", "<Ctrl><Shift>"),
            ("tile-move", "<Alt><Shift>"),
        ] {
            let act = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let me = self.clone();
            let moving = name == "tile-move";
            act.connect_activate(move |_, p| {
                let Some(d) = p
                    .and_then(|v| v.get::<String>())
                    .and_then(|d| crate::terminals::Dir::parse(&d))
                else {
                    return;
                };
                if moving {
                    me.terminals.move_towards(d);
                } else {
                    me.terminals.focus_towards(d);
                }
            });
            app.add_action(&act);
            for (dir, key) in [
                ("left", "Left"),
                ("right", "Right"),
                ("up", "Up"),
                ("down", "Down"),
            ] {
                app.set_accels_for_action(
                    &format!("app.{name}('{dir}')"),
                    &[&format!("{mods}{key}")],
                );
            }
            tile_actions.push(act);
        }
        let equal = gio::SimpleAction::new("tile-equal", None);
        let me = self.clone();
        equal.connect_activate(move |_, _| me.terminals.equalize());
        app.add_action(&equal);
        app.set_accels_for_action("app.tile-equal", &["<Ctrl><Shift>e"]);
        tile_actions.push(equal);
        *self.tile_actions.borrow_mut() = tile_actions;
        self.screens_changed();
        self.action(app, "copy", &["<Ctrl><Shift>c"], |a| a.terminals.copy());
        self.action(app, "paste", &["<Ctrl><Shift>v"], |a| a.terminals.paste());
        self.action(
            app,
            "zoom-in",
            &["<Ctrl>plus", "<Ctrl>equal", "<Ctrl>KP_Add"],
            |a| a.terminals.zoom(1.1),
        );
        self.action(
            app,
            "zoom-out",
            &["<Ctrl>minus", "<Ctrl>KP_Subtract"],
            |a| a.terminals.zoom(1.0 / 1.1),
        );
        self.action(app, "zoom-reset", &["<Ctrl>0", "<Ctrl>agrave"], |a| {
            a.terminals.zoom(0.0)
        });
        self.action(app, "add-game", &["<Ctrl><Shift>n"], |a| {
            let me = a.clone();
            crate::add_game::add_game(
                a.window.upcast_ref(),
                a.ctx.clone(),
                Rc::new(move |msg: String| {
                    me.toast(&msg);
                    me.refresh();
                }),
            );
        });
        self.action(app, "add-env", &[], |a| {
            let me = a.clone();
            dialogs::add_environment(a.window.upcast_ref(), a.ctx.clone(), move || me.refresh());
        });
        self.action(app, "import-games", &[], |a| {
            let me = a.clone();
            dialogs::import_games(a.window.upcast_ref(), a.ctx.clone(), move |msg| {
                me.toast(&msg);
                me.refresh();
            });
        });
        // Layout of the tiles, kept in the config.
        let current = self.ctx.borrow().config.agents.tile_layout.clone();
        self.terminals.set_layout(&current);
        let a = gio::SimpleAction::new_stateful(
            "tile-layout",
            Some(glib::VariantTy::STRING),
            &current.to_variant(),
        );
        let me = self.clone();
        a.connect_activate(move |a, p| {
            let Some(layout) = p.and_then(|v| v.get::<String>()) else {
                return;
            };
            a.set_state(&layout.to_variant());
            me.terminals.set_layout(&layout);
            me.show_screens();
            if !me.tile_button.is_active() && me.terminals.count() >= 2 {
                me.tile_button.set_active(true);
            }
            let mut c = me.ctx.borrow_mut();
            if c.config.agents.tile_layout != layout {
                c.config.agents.tile_layout = layout;
                if let Err(e) = c.save_config() {
                    drop(c);
                    me.toast(&tr!(
                        "Could not save the layout: {e}",
                        e = format!("{:#}", e)
                    ));
                }
            }
        });
        app.add_action(&a);
        self.action(app, "tile", &["<Ctrl><Shift>g"], |a| {
            a.show_screens();
            a.tile_button.set_active(!a.tile_button.is_active());
        });
        self.action(app, "new-agent", &["<Ctrl><Shift>a"], |a| a.new_agent());
        self.action(app, "recruit", &[], |a| {
            a.stack.set_visible_child_name("team");
            a.team.recruit();
        });
        self.action(app, "new-agent-form", &[], |a| a.new_agent_form());
        self.action(app, "agent-settings", &[], |a| a.agent_settings());
        self.action(app, "settings", &["<Ctrl>comma"], |a| a.settings());
        self.action(app, "discord", &[], |a| a.discord_settings());
        self.action(app, "publish", &["<Ctrl><Shift>p"], |a| a.publish());
        let w = self.window.clone();
        self.action(app, "quit", &["<Ctrl><Shift>q"], move |_| w.close());
        for (name, f) in [
            ("open-agent", App::open_agent as fn(&Rc<App>, i64)),
            ("stop-agent", App::stop_agent),
            ("archive-agent", App::archive_agent),
            ("unarchive-agent", App::unarchive_agent),
            ("delete-agent", App::delete_agent),
        ] {
            let a = gio::SimpleAction::new(name, Some(glib::VariantTy::INT64));
            let me = self.clone();
            a.connect_activate(move |_, p| {
                if let Some(id) = p.and_then(|v| v.get::<i64>()) {
                    f(&me, id);
                }
            });
            app.add_action(&a);
        }

        // Parameterised actions: terminal by index, page by name, environment, game.
        let a = gio::SimpleAction::new("terminal", Some(glib::VariantTy::INT32));
        let me = self.clone();
        a.connect_activate(move |_, p| {
            if let Some(i) = p.and_then(|v| v.get::<i32>()) {
                me.show_screens();
                me.terminals.select(i as usize);
            }
        });
        app.add_action(&a);
        for i in 1..=9 {
            app.set_accels_for_action(
                &format!("app.terminal({})", i - 1),
                &[
                    &format!("<Alt>{i}"),
                    &format!("<Alt>{}", AZERTY_DIGITS[i - 1]),
                ],
            );
        }

        let a = gio::SimpleAction::new("page", Some(glib::VariantTy::STRING));
        let me = self.clone();
        a.connect_activate(move |_, p| {
            if let Some(name) = p.and_then(|v| v.get::<String>()) {
                if name == "agents" || name == "screens" {
                    me.show_screens();
                    if let Some(t) = me.terminals.current() {
                        t.grab_focus();
                    }
                } else {
                    me.stack.set_visible_child_name(&name);
                }
            }
        });
        app.add_action(&a);
        let a = gio::SimpleAction::new("group", Some(glib::VariantTy::STRING));
        let me = self.clone();
        a.connect_activate(move |_, p| {
            if let Some(name) = p.and_then(|v| v.get::<String>()) {
                if let Some(gi) = GROUPS.iter().position(|(n, _, _)| *n == name) {
                    let page = me.group_last.borrow()[gi];
                    me.stack.set_visible_child_name(page);
                }
            }
        });
        app.add_action(&a);
        for (i, (name, _, _)) in GROUPS.iter().enumerate() {
            app.set_accels_for_action(
                &format!("app.group('{name}')"),
                &[
                    &format!("<Ctrl>{}", i + 1),
                    &format!("<Ctrl>{}", AZERTY_DIGITS[i]),
                ],
            );
        }

        let a = gio::SimpleAction::new("use-env", Some(glib::VariantTy::STRING));
        let me = self.clone();
        a.connect_activate(move |_, p| {
            if let Some(n) = p.and_then(|v| v.get::<String>()) {
                me.use_env(&n);
            }
        });
        app.add_action(&a);

        for (name, f) in [
            ("game-edit", App::edit_game as fn(&Rc<App>, String)),
            ("game-docs", App::edit_game),
            ("game-gdd", App::game_gdd),
            ("game-open", App::open_game_folder),
            ("agent-on-game", App::agent_on_game),
            ("game-remove", App::remove_game),
            ("game-archive", App::archive_game),
            ("game-unarchive", App::unarchive_game),
            ("game-publish", App::publish_game),
        ] {
            let a = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let me = self.clone();
            a.connect_activate(move |_, p| {
                if let Some(slug) = p.and_then(|v| v.get::<String>()) {
                    f(&me, slug);
                }
            });
            app.add_action(&a);
        }

        let a = gio::SimpleAction::new("terminal-in-game", Some(glib::VariantTy::STRING));
        let me = self.clone();
        a.connect_activate(move |_, p| {
            if let Some(slug) = p.and_then(|v| v.get::<String>()) {
                *me.selected_game.borrow_mut() = Some(slug.clone());
                me.new_terminal(Some(slug));
            }
        });
        app.add_action(&a);
    }

    fn edit_game(self: &Rc<Self>, slug: String) {
        let me = self.clone();
        crate::game_edit::edit_game(
            self.window.upcast_ref(),
            self.ctx.clone(),
            &slug,
            Rc::new(move |m: String| {
                me.toast(&m);
                me.refresh();
            }),
        );
    }

    fn game_gdd(self: &Rc<Self>, slug: String) {
        crate::gdd_window::open(Some(self.window.upcast_ref()), self.ctx.clone(), &slug);
    }

    fn open_game_folder(self: &Rc<Self>, slug: String) {
        let dir = {
            let c = self.ctx.borrow();
            games::get(&c.db, &slug)
                .ok()
                .and_then(|g| games::folders(&c.config, &g).get("game").cloned())
        };
        let Some(dir) = dir else { return };
        if !dir.is_dir() {
            return self.toast(&tr!(
                "{v1} does not exist yet",
                v1 = rovibe_core::util::display_path(&dir)
            ));
        }
        let me = self.clone();
        gtk::FileLauncher::new(Some(&gio::File::for_path(&dir))).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |r| {
                if let Err(e) = r {
                    me.toast(&e.to_string());
                }
            },
        );
    }

    fn remove_game(self: &Rc<Self>, slug: String) {
        let g = games::get(&self.ctx.borrow().db, &slug);
        let Ok(g) = g else { return };
        let me = self.clone();
        crate::game_edit::confirm_remove(
            self.window.upcast_ref(),
            self.ctx.clone(),
            &g,
            Rc::new(move |m: String| {
                if me.selected_game.borrow().as_deref() == Some(slug.as_str()) {
                    *me.selected_game.borrow_mut() = None;
                }
                me.toast(&m);
                me.refresh();
            }),
        );
    }

    /// Archive a game (asks first: its running agents are stopped).
    fn archive_game(self: &Rc<Self>, slug: String) {
        let g = games::get(&self.ctx.borrow().db, &slug);
        let Ok(g) = g else { return };
        let running = rovibe_core::agents::list(&self.ctx.borrow().db, false, Some(g.id))
            .unwrap_or_default()
            .iter()
            .filter(|a| a.is_active())
            .count();
        let mut body = tr!(
            "{name} leaves the list of games. Its folders, memory and team are kept: \
             \"Archived games\", at the bottom of the list, brings it back as it was.",
            name = g.name.as_str()
        );
        if running > 0 {
            body.push_str("\n\n");
            body.push_str(&tr!(
                "{n} session(s) still running on it will be stopped (their conversations are kept).",
                n = running
            ));
        }
        let d = adw::AlertDialog::new(
            Some(&tr!("Archive {name}?", name = g.name.as_str())),
            Some(&body),
        );
        d.add_response("cancel", tr!("Cancel"));
        d.add_response("archive", tr!("Archive"));
        d.set_response_appearance("archive", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("archive"));
        let me = self.clone();
        d.connect_response(None, move |_, r| {
            if r != "archive" {
                return;
            }
            let (me, slug) = (me.clone(), slug.clone());
            run_rovibe(
                vec!["game".into(), "archive".into(), slug.clone()],
                move |r| match r {
                    Ok(v) => {
                        if me.selected_game.borrow().as_deref() == Some(slug.as_str()) {
                            *me.selected_game.borrow_mut() = None;
                        }
                        me.toast(&tr!(
                            "{name} archived",
                            name = v["game"]["name"].as_str().unwrap_or(&slug)
                        ));
                        me.refresh();
                    }
                    Err(e) => me.toast(&e),
                },
            );
        });
        d.present(Some(&self.window));
    }

    fn unarchive_game(self: &Rc<Self>, slug: String) {
        let me = self.clone();
        run_rovibe(
            vec!["game".into(), "unarchive".into(), slug.clone()],
            move |r| match r {
                Ok(v) => {
                    *me.selected_game.borrow_mut() = Some(slug.clone());
                    me.toast(&tr!(
                        "{name} is back, with its team",
                        name = v["name"].as_str().unwrap_or(&slug)
                    ));
                    me.refresh();
                }
                Err(e) => me.toast(&e),
            },
        );
    }

    fn commands(self: &Rc<Self>) -> Vec<Command> {
        let mut c = vec![
            Command::new(tr!("New agent"), "Ctrl+Shift+A", "app.new-agent"),
            Command::new(tr!("New agent with a task…"), "", "app.new-agent-form"),
            Command::new(
                tr!("Agent settings (command, start directly)…"),
                "",
                "app.agent-settings",
            ),
            Command::new(tr!("Settings: language…"), "Ctrl+,", "app.settings"),
            Command::new(tr!("New shell"), "Ctrl+Shift+T", "app.new-terminal"),
            Command::new(tr!("Close terminal"), "Ctrl+Shift+W", "app.close-terminal"),
            Command::new(
                tr!("Sessions side by side / back to tabs"),
                "Ctrl+Shift+G",
                "app.tile",
            ),
            Command::new(
                tr!("Equal sizes for the tiles"),
                "Ctrl+Shift+E",
                "app.tile-equal",
            ),
            Command::new(
                tr!("Swap the tile with the one on its left"),
                "Alt+Shift+←",
                "app.tile-move",
            )
            .with_target("left".to_string()),
            Command::new(
                tr!("Swap the tile with the one on its right"),
                "Alt+Shift+→",
                "app.tile-move",
            )
            .with_target("right".to_string()),
            Command::new(
                tr!("Swap the tile with the one above"),
                "Alt+Shift+↑",
                "app.tile-move",
            )
            .with_target("up".to_string()),
            Command::new(
                tr!("Swap the tile with the one below"),
                "Alt+Shift+↓",
                "app.tile-move",
            )
            .with_target("down".to_string()),
            Command::new(tr!("Next terminal"), "Ctrl+PgDn", "app.next-terminal"),
            Command::new(tr!("Previous terminal"), "Ctrl+PgUp", "app.prev-terminal"),
            Command::new(tr!("Add or import a game…"), "Ctrl+Shift+N", "app.add-game"),
            Command::new(tr!("Import games from a folder…"), "", "app.import-games"),
            Command::new(tr!("New environment…"), "", "app.add-env"),
            Command::new(tr!("API keys…"), "", "app.api-keys"),
            Command::new(
                tr!("Discord bot (talk to your agents from anywhere)…"),
                "",
                "app.discord",
            ),
            Command::new(
                tr!("Back up now (database, config, game memory)"),
                "",
                "app.backup",
            ),
            Command::new(
                tr!("Publish the selected game to players…"),
                "Ctrl+Shift+P",
                "app.publish",
            ),
            Command::new(tr!("Zoom terminals in"), "Ctrl++", "app.zoom-in"),
            Command::new(tr!("Zoom terminals out"), "Ctrl+-", "app.zoom-out"),
            Command::new(tr!("Reset terminal zoom"), "Ctrl+0", "app.zoom-reset"),
            Command::new(tr!("Quit"), "Ctrl+Shift+Q", "app.quit"),
        ];
        for (i, (name, title, _)) in GROUPS.iter().enumerate() {
            c.push(
                Command::new(
                    tr!("Go to {title}", title = rovibe_core::i18n::tr(title)),
                    format!("Ctrl+{}", i + 1),
                    "app.group",
                )
                .with_target(name.to_string()),
            );
        }
        for (name, title, _) in PAGES.iter() {
            c.push(
                Command::new(
                    tr!("Go to {title}", title = rovibe_core::i18n::tr(title)),
                    "",
                    "app.page",
                )
                .with_target(name.to_string()),
            );
        }
        let ctx = self.ctx.borrow();
        for e in &ctx.config.environments {
            c.push(
                Command::new(
                    tr!("Use environment {name}", name = e.name),
                    "",
                    "app.use-env",
                )
                .with_target(e.name.clone()),
            );
        }
        let env = ctx.config.default_environment().map(|e| e.name.clone());
        if let Ok(list) = games::list_active(&ctx.db, env.as_deref()) {
            for g in list {
                c.push(
                    Command::new(
                        tr!("New terminal in {name}", name = g.name),
                        "",
                        "app.terminal-in-game",
                    )
                    .with_target(g.slug),
                );
            }
        }
        if let Ok(list) = rovibe_core::agents::list(&ctx.db, false, None) {
            for a in list {
                c.push(
                    Command::new(
                        tr!("Open agent {name}", name = a.name),
                        "",
                        "app.open-agent",
                    )
                    .with_target(a.id),
                );
                if a.is_active() {
                    c.push(
                        Command::new(
                            tr!("Stop agent {name}", name = a.name),
                            "",
                            "app.stop-agent",
                        )
                        .with_target(a.id),
                    );
                }
                c.push(
                    Command::new(
                        tr!("Archive agent {name}", name = a.name),
                        "",
                        "app.archive-agent",
                    )
                    .with_target(a.id),
                );
                c.push(
                    Command::new(
                        tr!("Delete agent {name}…", name = a.name),
                        "",
                        "app.delete-agent",
                    )
                    .with_target(a.id),
                );
            }
        }
        if let Ok(list) = rovibe_core::agents::archived(&ctx.db, None) {
            for a in list {
                c.push(
                    Command::new(
                        tr!("Open archived agent {name}", name = a.name),
                        "",
                        "app.open-agent",
                    )
                    .with_target(a.id),
                );
                c.push(
                    Command::new(
                        tr!("Restore archived agent {name}", name = a.name),
                        "",
                        "app.unarchive-agent",
                    )
                    .with_target(a.id),
                );
            }
        }
        for (i, t) in self.terminals.tabs().iter().enumerate() {
            let hint = if i < 9 {
                tr!("Alt+{v1}", v1 = i + 1)
            } else {
                String::new()
            };
            c.push(
                Command::new(
                    tr!("Switch to {title}", title = t.title),
                    hint,
                    "app.terminal",
                )
                .with_target(i as i32),
            );
        }
        c
    }

    fn toast(&self, msg: &str) {
        // Messages are plain text (errors contain `<id>`, paths…): never Pango markup.
        let t = adw::Toast::new(msg);
        t.set_use_markup(false);
        self.toasts.add_toast(t);
    }

    fn use_env(self: &Rc<Self>, name: &str) {
        {
            let mut ctx = self.ctx.borrow_mut();
            if ctx.config.active_environment.as_deref() == Some(name) {
                return;
            }
            ctx.config.active_environment = Some(name.to_string());
            if let Err(e) = ctx.save_config() {
                drop(ctx);
                self.toast(&tr!("Cannot save the config: {e}", e = format!("{:#}", e)));
                return;
            }
        }
        *self.selected_game.borrow_mut() = None;
        self.refresh();
    }

    fn reload_from_disk(self: &Rc<Self>) {
        let reloaded = {
            let mut ctx = self.ctx.borrow_mut();
            match rovibe_core::Config::load_or_default(&ctx.paths.config_file()) {
                Ok(cfg) if cfg != ctx.config => {
                    ctx.config = cfg;
                    true
                }
                Ok(_) => false,
                Err(e) => {
                    drop(ctx);
                    self.toast(&tr!(
                        "config.toml has an error: {e}",
                        e = format!("{:#}", e)
                    ));
                    false
                }
            }
        };
        let _ = reloaded;
        self.refresh();
        self.sync_agents();
    }

    /// Rebuilds everything that shows data: environment picker, sidebar, status bar.
    pub fn refresh(self: &Rc<Self>) {
        let (names, active) = {
            let ctx = self.ctx.borrow();
            let names: Vec<String> = ctx
                .config
                .environments
                .iter()
                .map(|e| e.name.clone())
                .collect();
            (
                names,
                ctx.config.default_environment().map(|e| e.name.clone()),
            )
        };
        self.syncing_env.set(true);
        self.env_model.splice(
            0,
            self.env_model.n_items(),
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        if let Some(i) = active
            .as_ref()
            .and_then(|a| names.iter().position(|n| n == a))
        {
            self.env_drop.set_selected(i as u32);
        }
        self.env_drop.set_visible(!names.is_empty());
        self.syncing_env.set(false);
        self.refresh_sidebar();
        self.refresh_status();
        self.after_status();
        self.refresh_assets();
        self.memory.env_changed();
        self.stats.env_changed();
    }

    /// Reloads the Assets page only when the library changed (database events are frequent).
    fn refresh_assets(&self) {
        let sig = self
            .ctx
            .borrow()
            .db
            .query_row(
                "SELECT count(*), coalesce(max(updated_at), 0) + (SELECT count(*) FROM asset_upload) + \
                 (SELECT count(*) FROM asset_game), coalesce(max(id), 0) FROM asset",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap_or((0, 0, 0));
        if sig != self.assets_sig.get() {
            self.assets_sig.set(sig);
            self.assets.reload();
        }
    }

    fn refresh_sidebar(self: &Rc<Self>) {
        if self.side_menu_open.get() {
            self.side_stale.set(true);
            return;
        }
        self.rebuilding_sidebar.set(true);
        while let Some(row) = self.sidebar.row_at_index(0) {
            self.sidebar.remove(&row);
        }
        let mut rows = vec![];
        let ctx = self.ctx.borrow();
        let env = ctx.config.default_environment().map(|e| e.name.clone());
        let (list, archived_games): (Vec<games::Game>, Vec<games::Game>) =
            games::list(&ctx.db, env.as_deref())
                .unwrap_or_default()
                .into_iter()
                .partition(|g| !g.is_archived());
        // Each game's team (team.rs): people who list it, or no game at all.
        let people = ctx
            .config
            .default_environment()
            .and_then(|e| rovibe_core::team::list(e, false).ok())
            .unwrap_or_default();
        let tabs = self.terminals.tabs();
        // Every game's colour (tabs may show games of other environments).
        self.terminals.set_game_colors(
            &games::list(&ctx.db, None)
                .unwrap_or_default()
                .iter()
                .map(|g| (g.slug.clone(), g.color()))
                .collect::<Vec<_>>(),
        );
        // Agents idle for `archive_after_h` move to their game's "Archived" fold, except those open here.
        let keep: Vec<i64> = tabs.iter().filter_map(|t| t.agent).collect();
        let _ = rovibe_core::agents::archive_idle(
            &ctx.db,
            i64::from(ctx.config.agents.archive_after_h) * 3600,
            &keep,
            rovibe_core::util::now(),
        );
        let mut agents = rovibe_core::agents::list(&ctx.db, false, None).unwrap_or_default();
        agents.reverse(); // oldest first under each game
        let archived = rovibe_core::agents::archived(&ctx.db, None).unwrap_or_default();
        self.agents_sig.set(rovibe_core::agents::signature(&ctx.db));

        if list.is_empty() {
            // Empty sidebar: say how games get here, with the button right there.
            let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
            b.set_margin_top(12);
            b.set_margin_bottom(12);
            let l = gtk::Label::new(Some(if env.is_none() {
                tr!(
                    "No game yet. RoVibe first asks where to save your work (an environment), then adds \
                 your game: a new one, one already on Roblox, a place file or folders you have."
                )
            } else {
                tr!(
                    "No game yet. Add a new one, or import one already on Roblox, a place file \
                 (.rbxl) or folders you have."
                )
            }));
            l.set_wrap(true);
            l.set_xalign(0.0);
            l.add_css_class("dim-label");
            b.append(&l);
            let add = gtk::Button::with_label(tr!("Add a game…"));
            add.set_action_name(Some("app.add-game"));
            add.add_css_class("suggested-action");
            add.add_css_class("pill");
            b.append(&add);
            self.sidebar.append(&b);
            if let Some(row) = b.parent().and_downcast::<gtk::ListBoxRow>() {
                row.set_selectable(false);
                row.set_activatable(false);
            }
            rows.push(SideRow::Game(String::new()));
        }
        // The selected game (else the first) lists its team; the others say how many they are.
        let team_of = self
            .selected_game
            .borrow()
            .clone()
            .filter(|s| list.iter().any(|g| &g.slug == s))
            .or_else(|| list.first().map(|g| g.slug.clone()));
        *self.shown_team.borrow_mut() = team_of.clone();
        for g in &list {
            let members: Vec<_> = people
                .iter()
                .filter(|e| rovibe_core::team::works_on(&e.profile, Some(&g.slug)))
                .collect();
            let expanded = team_of.as_deref() == Some(g.slug.as_str());
            let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let name = gtk::Label::new(Some(&g.name));
            name.set_xalign(0.0);
            name.add_css_class("rv-game");
            b.append(&name);
            let sub = gtk::Label::new(Some(&if expanded || members.is_empty() {
                g.slug.clone()
            } else {
                tr!(
                    "{slug} · {n} employee(s)",
                    slug = g.slug.as_str(),
                    n = members.len()
                )
            }));
            sub.set_xalign(0.0);
            sub.add_css_class("rv-slug");
            b.append(&sub);
            b.set_hexpand(true);
            b.set_tooltip_text(Some(
                tr!("Select, then Ctrl+Shift+T to open a terminal in its folder. Right-click: edit, remove…"),
            ));
            // Its menu: the ⋯ button, or a right-click anywhere on the row.
            let menu = gio::Menu::new();
            for (label, action) in [
                (tr!("New agent on this game"), "agent-on-game"),
                (tr!("Edit, link, import its code…"), "game-edit"),
                (tr!("Game design document…"), "game-gdd"),
                (tr!("Context documents…"), "game-docs"),
                (tr!("Open its folder"), "game-open"),
                (tr!("Publish to players…"), "game-publish"),
                (tr!("New shell in its folder"), "terminal-in-game"),
                (tr!("Archive this game…"), "game-archive"),
                (tr!("Remove from RoVibe…"), "game-remove"),
            ] {
                let item = gio::MenuItem::new(Some(label), None);
                item.set_action_and_target_value(
                    Some(&format!("app.{action}")),
                    Some(&g.slug.to_variant()),
                );
                menu.append_item(&item);
            }
            let more = gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .menu_model(&menu)
                .valign(gtk::Align::Center)
                .tooltip_text(tr!("Edit, remove…"))
                .build();
            more.add_css_class("flat");
            more.add_css_class("rv-game-more");
            self.guard_side_menu(&more);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            let stripe = gtk::Box::new(gtk::Orientation::Vertical, 0);
            stripe.add_css_class("rv-gbar");
            stripe.add_css_class(&crate::terminals::game_class(&g.slug));
            stripe.set_tooltip_text(Some(tr!(
                "Its colour on tiles and tabs (Edit… to change it)"
            )));
            row.append(&stripe);
            row.append(&b);
            row.append(&more);
            let right = gtk::GestureClick::builder()
                .button(3)
                .propagation_phase(gtk::PropagationPhase::Capture)
                .build();
            let m2 = more.clone();
            right.connect_pressed(move |_, _, _, _| m2.popup());
            row.add_controller(right);
            self.sidebar.append(&row);
            rows.push(SideRow::Game(g.slug.clone()));
            if expanded {
                for e in &members {
                    rows.push(self.member_row(g, e, &agents));
                }
            }
            // Sessions that are not an employee's (the Discord orchestrator, the Stats analysis…).
            for a in agents
                .iter()
                .filter(|a| a.game_id == Some(g.id) && a.employee.is_none())
            {
                rows.push(self.agent_row(a));
            }
            for t in tabs
                .iter()
                .filter(|t| t.agent.is_none() && t.game.as_deref() == Some(g.slug.as_str()))
            {
                rows.push(self.terminal_row(t));
            }
            // Last under the game: the "Archived" fold, closed by default.
            let arch: Vec<_> = archived
                .iter()
                .filter(|a| a.game_id == Some(g.id) && a.employee.is_none())
                .collect();
            if !arch.is_empty() {
                let open = self.archive_open.borrow().contains(&g.slug);
                rows.push(self.archive_fold(&g.slug, arch.len(), open));
                if open {
                    for a in arch {
                        rows.push(self.agent_row(a));
                    }
                }
            }
        }
        let loose: Vec<_> = tabs
            .iter()
            .filter(|t| {
                (t.game.is_none() || !list.iter().any(|g| Some(&g.slug) == t.game.as_ref()))
                    && !t.agent.is_some_and(|id| {
                        agents.iter().chain(archived.iter()).any(|a| {
                            a.id == id
                                && a.game_id
                                    .is_some_and(|gid| list.iter().any(|g| g.id == gid))
                        })
                    })
            })
            .collect();
        if !loose.is_empty() {
            let l = gtk::Label::new(Some(tr!("Other terminals")));
            l.set_xalign(0.0);
            l.add_css_class("rv-game");
            self.sidebar.append(&l);
            rows.push(SideRow::Game(String::new()));
            for t in loose {
                rows.push(self.terminal_row(t));
            }
        }
        // At the bottom: the archived games, folded.
        if !archived_games.is_empty() {
            let open = self.games_fold_open.get();
            let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            b.add_css_class("rv-games-fold");
            b.set_margin_top(10);
            let arrow = gtk::Image::from_icon_name(if open {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            });
            let l = gtk::Label::new(Some(&tr!("Archived games ({n})", n = archived_games.len())));
            l.set_xalign(0.0);
            b.append(&arrow);
            b.append(&l);
            b.set_tooltip_text(Some(tr!(
                "Games you put away: their folders, memory and team are kept. Bring one back from its menu."
            )));
            self.sidebar.append(&b);
            rows.push(SideRow::GamesFold);
            if open {
                for g in &archived_games {
                    rows.push(self.archived_game_row(g));
                }
            }
        }
        // Keep the selected game highlighted (or select the first game).
        let selected = self.selected_game.borrow().clone();
        let pos = rows
            .iter()
            .position(|r| matches!(r, SideRow::Game(s) if Some(s) == selected.as_ref()))
            .or_else(|| {
                rows.iter()
                    .position(|r| matches!(r, SideRow::Game(s) if !s.is_empty()))
            });
        *self.side_rows.borrow_mut() = rows;
        drop(ctx);
        self.sidebar.select_row(None::<&gtk::ListBoxRow>);
        self.rebuilding_sidebar.set(false);
        if let Some(i) = pos {
            self.sidebar
                .select_row(self.sidebar.row_at_index(i as i32).as_ref());
        }
        self.schedule_agent_sync();
    }

    /// An employee under their game: their state, a click opens the messaging window.
    fn member_row(
        self: &Rc<Self>,
        g: &games::Game,
        e: &rovibe_core::team::Employee,
        agents: &[rovibe_core::agents::Agent],
    ) -> SideRow {
        let p = &e.profile;
        let live = agents
            .iter()
            .filter(|a| a.employee.as_deref() == Some(p.slug.as_str()) && a.is_active())
            .max_by_key(|a| a.id);
        let (class, state) = match live {
            Some(a) if a.state == "waiting" || a.state == "blocked" => {
                ("waiting", tr!("waits for you"))
            }
            Some(_) => ("working", tr!("at work")),
            None if rovibe_core::agents::unseen(&self.ctx.borrow().paths, agents, &p.slug)
                .is_some() =>
            {
                ("done", tr!("finished"))
            }
            None => ("stopped", tr!("on a break")),
        };
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        b.add_css_class("rv-agent");
        b.add_css_class("rv-member");
        let dot = gtk::Label::new(Some("●"));
        dot.add_css_class(&format!("rv-dot-{class}"));
        let name = gtk::Label::new(Some(&p.name));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let st = gtk::Label::new(Some(state));
        st.add_css_class("rv-member-state");
        b.append(&dot);
        b.append(&name);
        b.append(&st);
        let mut tip = tr!(
            "{name} · {cli}\nClick to talk to them (their screen: in the office)",
            name = p.name.as_str(),
            cli = p.cli.as_str()
        );
        if let Some(m) = live.and_then(|a| a.waiting_for.as_ref().or(a.last_message.as_ref())) {
            tip.push_str(&format!("\n{m}"));
        }
        b.set_tooltip_text(Some(&tip));
        self.sidebar.append(&b);
        if let Some(row) = b.parent().and_downcast::<gtk::ListBoxRow>() {
            row.set_selectable(false);
            row.add_css_class("rv-member-row");
        }
        SideRow::Member(g.slug.clone(), p.slug.clone())
    }

    /// An archived game in the open fold: dimmed, with "Bring back" in its menu.
    fn archived_game_row(self: &Rc<Self>, g: &games::Game) -> SideRow {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        b.add_css_class("rv-archived");
        let name = gtk::Label::new(Some(&g.name));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.add_css_class("rv-game");
        b.append(&name);
        let back = gtk::Button::with_label(tr!("Bring back"));
        back.add_css_class("flat");
        back.set_valign(gtk::Align::Center);
        back.set_tooltip_text(Some(tr!("Back in the list, with its team")));
        back.set_action_name(Some("app.game-unarchive"));
        back.set_action_target_value(Some(&g.slug.to_variant()));
        b.append(&back);
        self.sidebar.append(&b);
        if let Some(row) = b.parent().and_downcast::<gtk::ListBoxRow>() {
            row.set_selectable(false);
            row.set_activatable(false);
        }
        SideRow::ArchivedGame(g.slug.clone())
    }

    fn agent_row(self: &Rc<Self>, a: &rovibe_core::agents::Agent) -> SideRow {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        b.add_css_class("rv-agent");
        let dot = gtk::Label::new(Some("●"));
        dot.add_css_class(&format!("rv-dot-{}", a.state));
        dot.set_valign(gtk::Align::Start);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_hexpand(true);
        let open = self.terminals.of_agent(a.id).is_some();
        let l = gtk::Label::new(Some(&if open {
            format!("{} ▸", a.name)
        } else {
            a.name.clone()
        }));
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let sub = gtk::Label::new(Some(&agent_line(a)));
        sub.set_xalign(0.0);
        sub.set_ellipsize(gtk::pango::EllipsizeMode::End);
        sub.add_css_class("rv-agent-sub");
        text.append(&l);
        text.append(&sub);
        b.append(&dot);
        b.append(&text);
        if a.is_active() {
            let stop = gtk::Button::from_icon_name("media-playback-stop-symbolic");
            stop.add_css_class("flat");
            stop.add_css_class("rv-agent-stop");
            stop.set_valign(gtk::Align::Center);
            stop.set_tooltip_text(Some(tr!("Stop (the conversation is kept)")));
            stop.set_action_name(Some("app.stop-agent"));
            stop.set_action_target_value(Some(&a.id.to_variant()));
            b.append(&stop);
        }
        // Its menu: the ⋯ button (shown under the pointer), or a right-click on the row.
        let menu = gio::Menu::new();
        let items: [(&str, &str); 3] = if a.is_archived() {
            [
                (tr!("Open its session"), "open-agent"),
                (tr!("Back to the list"), "unarchive-agent"),
                (tr!("Delete…"), "delete-agent"),
            ]
        } else {
            [
                (tr!("Open its session"), "open-agent"),
                (tr!("Archive"), "archive-agent"),
                (tr!("Delete…"), "delete-agent"),
            ]
        };
        for (label, action) in items {
            let item = gio::MenuItem::new(Some(label), None);
            item.set_action_and_target_value(
                Some(&format!("app.{action}")),
                Some(&a.id.to_variant()),
            );
            menu.append_item(&item);
        }
        let more = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .menu_model(&menu)
            .valign(gtk::Align::Center)
            .tooltip_text(if a.is_archived() {
                tr!("Back to the list, delete…")
            } else {
                tr!("Archive, delete…")
            })
            .build();
        more.add_css_class("flat");
        more.add_css_class("rv-agent-more");
        self.guard_side_menu(&more);
        b.append(&more);
        let right = gtk::GestureClick::builder()
            .button(3)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let m2 = more.clone();
        right.connect_pressed(move |_, _, _, _| m2.popup());
        b.add_controller(right);
        if a.is_archived() {
            b.add_css_class("rv-archived");
        }
        let mut tip = format!("{} · {}", a.name, a.state);
        if let Some(t) = &a.task {
            tip.push_str(&tr!("\nTask: {t}", t));
        }
        if let Some(m) = a.waiting_for.as_ref().or(a.last_message.as_ref()) {
            tip.push_str(&format!("\n{m}"));
        }
        if let Some(w) = a.worktree.as_ref().or(a.cwd.as_ref()) {
            tip.push_str(&format!("\n{w}"));
        }
        if a.is_archived() {
            tip.push_str(tr!("\nArchived: write to it to bring it back to the list"));
        }
        tip.push_str(tr!(
            "\nClick to open its session · right-click: archive, delete…"
        ));
        b.set_tooltip_text(Some(&tip));
        self.sidebar.append(&b);
        SideRow::Agent(a.id)
    }

    /// The "▸ Archived (n)" row at the bottom of a game: a click opens or closes it.
    fn archive_fold(&self, slug: &str, n: usize, open: bool) -> SideRow {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        b.add_css_class("rv-agent");
        b.add_css_class("rv-archive-fold");
        let arrow = gtk::Image::from_icon_name(if open {
            "pan-down-symbolic"
        } else {
            "pan-end-symbolic"
        });
        let l = gtk::Label::new(Some(&tr!("Archived ({n})", n)));
        l.set_xalign(0.0);
        b.append(&arrow);
        b.append(&l);
        b.set_tooltip_text(Some(
            tr!("Agents you archived, or idle for a day (Agent settings…). Write to one to bring it back."),
        ));
        self.sidebar.append(&b);
        SideRow::Archived(slug.to_string())
    }

    /// While a sidebar popover is open the sidebar is not rebuilt (it would close the menu); it is
    /// rebuilt once the menu closes, after its action ran.
    fn guard_side_menu(self: &Rc<Self>, more: &gtk::MenuButton) {
        let Some(pop) = more.popover() else { return };
        let me = Rc::downgrade(self);
        pop.connect_show(move |_| {
            if let Some(me) = me.upgrade() {
                me.side_menu_open.set(true);
            }
        });
        let me = Rc::downgrade(self);
        pop.connect_closed(move |_| {
            let Some(me) = me.upgrade() else { return };
            me.side_menu_open.set(false);
            if me.side_stale.replace(false) {
                glib::idle_add_local_once(move || me.refresh_sidebar());
            }
        });
    }

    /// Every 10 minutes, moves agents idle for `[agents] archive_after_h` to the "Archived" fold
    /// (the sidebar also does it each time it is rebuilt).
    fn schedule_auto_archive(self: &Rc<Self>) {
        let me = Rc::downgrade(self);
        glib::timeout_add_seconds_local(600, move || {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let keep: Vec<i64> = me.terminals.tabs().iter().filter_map(|t| t.agent).collect();
            let n = {
                let ctx = me.ctx.borrow();
                rovibe_core::agents::archive_idle(
                    &ctx.db,
                    i64::from(ctx.config.agents.archive_after_h) * 3600,
                    &keep,
                    rovibe_core::util::now(),
                )
                .unwrap_or(0)
            };
            if n > 0 {
                me.refresh_sidebar();
            }
            glib::ControlFlow::Continue
        });
    }

    /// A minute after the start, then every 10 minutes: the reports of the days of work that ended (seance.rs),
    /// written by `rovibe team pause-cafe --due`.
    fn schedule_reports(self: &Rc<Self>) {
        fn look(me: &Rc<App>) {
            let due = {
                let c = me.ctx.borrow();
                let now = rovibe_core::util::now();
                c.config
                    .default_environment()
                    .and_then(|env| rovibe_core::team::list(env, false).ok())
                    .unwrap_or_default()
                    .iter()
                    .any(|e| rovibe_core::seance::due(&c.db, &c.config, e, now))
            };
            if !due {
                return;
            }
            let me = me.clone();
            let args = vec!["team".into(), "pause-cafe".into(), "--due".into()];
            run_rovibe(args, move |_| me.team.reload(false));
        }
        let me = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(60, move || {
            if let Some(me) = me.upgrade() {
                look(&me);
            }
        });
        let me = Rc::downgrade(self);
        glib::timeout_add_seconds_local(600, move || {
            let Some(me) = me.upgrade() else {
                return glib::ControlFlow::Break;
            };
            look(&me);
            glib::ControlFlow::Continue
        });
    }

    /// Rebuilds the sidebar when an agent changed (hooks write the database from other processes).
    fn refresh_agents(self: &Rc<Self>) {
        let sig = rovibe_core::agents::signature(&self.ctx.borrow().db);
        if sig != self.agents_sig.get() {
            self.refresh_sidebar();
        }
    }

    /// Asks Claude Code (and tmux) how the active agents really are. Hooks keep the states current;
    /// this catches what they cannot see (a session killed, a reboot).
    fn sync_agents(self: &Rc<Self>) {
        let any = rovibe_core::agents::any_active(&self.ctx.borrow().db);
        if !any || self.syncing_agents.replace(true) {
            return;
        }
        // Messages written to someone busy (chat window) wait for the end of their turn; the Discord bot
        // delivers them when it runs, the window otherwise.
        let flush = {
            let c = self.ctx.borrow();
            !rovibe_core::orchestrator::queued(&c.db)
                .unwrap_or_default()
                .is_empty()
                && rovibe_core::orchestrator::running_bot(&c.paths).is_none()
        };
        // Colleagues' messages: hooks deliver them at the end of a turn, this catches what they missed.
        let team = {
            let c = self.ctx.borrow();
            rovibe_core::teamtalk::any_open(&c.db)
                || rovibe_core::teamtalk::due(&c.db).is_ok_and(|d| !d.is_empty())
        };
        let me = self.clone();
        run_rovibe(vec!["agent".into(), "sync".into()], move |_| {
            if team {
                run_rovibe(vec!["team".into(), "deliver".into()], |_| {});
            }
            if flush {
                let me = me.clone();
                run_rovibe(vec!["agent".into(), "flush".into()], move |_| {
                    me.syncing_agents.set(false);
                    me.refresh_agents();
                });
                return;
            }
            me.syncing_agents.set(false);
            me.refresh_agents();
        });
    }

    /// While the window is in front and some agent is active, sync every 10 s.
    fn schedule_agent_sync(self: &Rc<Self>) {
        let any = rovibe_core::agents::any_active(&self.ctx.borrow().db);
        if !any || self.agent_tick.replace(true) {
            return;
        }
        let me = self.clone();
        glib::timeout_add_seconds_local_once(10, move || {
            me.agent_tick.set(false);
            if me.window.is_active() {
                me.sync_agents();
                me.schedule_agent_sync();
            }
        });
    }

    /// Publish the selected game to players (only here, only by you: plan §8).
    fn publish(self: &Rc<Self>) {
        let Some(slug) = self.selected_game.borrow().clone() else {
            return self.toast(tr!("Select a game in the sidebar first"));
        };
        self.publish_game(slug);
    }

    /// The Publish dialog of one game (its sidebar menu).
    fn publish_game(self: &Rc<Self>, slug: String) {
        let Some(g) = crate::publish::game(&self.ctx, &slug) else {
            return self.toast(tr!("Unknown game"));
        };
        let me = self.clone();
        crate::publish::dialog(
            self.window.upcast_ref(),
            self.ctx.clone(),
            g,
            Rc::new(move |m: &str| me.toast(m)),
        );
    }

    /// "+ Agent": starts an agent on the selected game at once with the agent settings (no task), or
    /// opens the form when `[agents] quick_start` is off or no game can be picked.
    fn new_agent(self: &Rc<Self>) {
        let (quick, game) = {
            let c = self.ctx.borrow();
            let env = c.config.default_environment().map(|e| e.name.clone());
            let list = games::list_active(&c.db, env.as_deref()).unwrap_or_default();
            let selected = self
                .selected_game
                .borrow()
                .clone()
                .filter(|s| list.iter().any(|g| &g.slug == s));
            let only = (list.len() == 1).then(|| list[0].slug.clone());
            (c.config.agents.quick_start, selected.or(only))
        };
        match (quick, game) {
            (true, Some(g)) => self.agent_on_game(g),
            _ => self.new_agent_form(),
        }
    }

    fn agent_on_game(self: &Rc<Self>, game: String) {
        let req = dialogs::AgentRequest {
            game,
            task: String::new(),
            name: None,
            model: None,
            permission_mode: None,
            employee: None,
            mission: None,
            chat: false,
            open: true,
            checks: vec![],
        };
        self.start_agent(req, Rc::new(|_| {}));
    }

    fn start_agent(self: &Rc<Self>, req: dialogs::AgentRequest, done: dialogs::StartDone) {
        let me = self.clone();
        let game = req.game.clone();
        let starting = adw::Toast::new(&tr!("Starting an agent on {game}…", game));
        starting.set_use_markup(false);
        me.toasts.add_toast(starting.clone());
        let args = req.args();
        let open = req.open;
        let req_retry = Rc::new(req);
        run_rovibe(args, move |r| match r {
            Ok(v) => {
                starting.dismiss();
                done(Ok(()));
                me.refresh_sidebar();
                if let (Some(id), true) = (v["id"].as_i64(), open) {
                    me.open_agent(id);
                }
            }
            Err(e) => {
                starting.dismiss();
                if e.contains("accept the trust prompt") {
                    me.open_trust_terminal(&game);
                } else if e.contains("has no code or game folder on disk yet") {
                    me.offer_code_folder(&game, req_retry.clone());
                } else {
                    me.toast(&e);
                }
                done(Err(e));
                me.refresh_sidebar();
            }
        });
    }

    /// The game's code folder does not exist yet: offer to create it, then start the agent again.
    fn offer_code_folder(self: &Rc<Self>, game: &str, retry: Rc<dialogs::AgentRequest>) {
        let code = {
            let c = self.ctx.borrow();
            games::get(&c.db, game)
                .ok()
                .and_then(|g| games::folders(&c.config, &g).get("code").cloned())
        };
        let Some(code) = code else { return };
        let t = adw::Toast::builder()
            .title(tr!(
                "{game} has no folder yet ({v1})",
                game,
                v1 = rovibe_core::util::display_path(&code)
            ))
            .button_label(tr!("Create it and start"))
            .timeout(10)
            .build();
        t.set_use_markup(false);
        let me = self.clone();
        t.connect_button_clicked(move |_| match std::fs::create_dir_all(&code) {
            Ok(()) => me.start_agent((*retry).clone(), Rc::new(|_| {})),
            Err(e) => me.toast(&e.to_string()),
        });
        self.toasts.add_toast(t);
    }

    /// Once, after the update that brought the team: the agents of the old one-agent-per-task list
    /// go (the user chose it; Claude Code keeps their transcripts), and the Team page opens to hire.
    fn retire_old_agents(self: &Rc<Self>) {
        let n = rovibe_core::agents::legacy(&self.ctx.borrow().db)
            .map(|v| v.len())
            .unwrap_or(0);
        if n == 0 {
            return;
        }
        let me = self.clone();
        run_rovibe(vec!["agent".into(), "retire-old".into()], move |r| {
            match r {
                Ok(v) => {
                    let n = v["deleted"].as_u64().unwrap_or(0);
                    me.toast(&tr!(
                        "The team replaces the agent list: {n} old agent(s) removed. Recruit your first employee on the Team page.",
                        n
                    ));
                }
                Err(e) => me.toast(&e),
            }
            me.refresh_sidebar();
            me.stack.set_visible_child_name("team");
            me.team.reload(true);
        });
    }

    /// The video editor RoVibe comes with joins each team, once (someone let go does not come back).
    fn video_editor(self: &Rc<Self>) {
        let me = self.clone();
        run_rovibe(vec!["team".into(), "video-editor".into()], move |r| {
            let Ok(v) = r else { return };
            let hired = v["hired"].as_array().cloned().unwrap_or_default();
            let Some(name) = hired.first().and_then(|h| h["name"].as_str()) else {
                return;
            };
            me.toast(&tr!(
                "{name} joined the team: they film your games and cut their videos",
                name
            ));
            me.team.reload(true);
        });
    }

    fn new_agent_form(self: &Rc<Self>) {
        let me = self.clone();
        dialogs::new_agent(
            self.window.upcast_ref(),
            self.ctx.clone(),
            self.selected_game.borrow().clone(),
            Rc::new(move |req, done| me.start_agent(req, done)),
        );
    }

    fn settings(self: &Rc<Self>) {
        let me = self.clone();
        let window = self.window.clone();
        dialogs::settings(
            self.window.upcast_ref(),
            self.ctx.clone(),
            move |m| {
                me.toast(&m);
                me.refresh_status();
                me.after_status();
            },
            move || {
                crate::RESTART.store(true, std::sync::atomic::Ordering::SeqCst);
                let app = window.application();
                window.close();
                if let Some(app) = app {
                    app.quit();
                }
            },
        );
    }

    fn discord_settings(self: &Rc<Self>) {
        let me = self.clone();
        crate::discord::settings(self.window.upcast_ref(), self.ctx.clone(), move |m| {
            me.toast(&m)
        });
    }

    fn agent_settings(self: &Rc<Self>) {
        let me = self.clone();
        dialogs::agent_settings(self.window.upcast_ref(), self.ctx.clone(), move |m| {
            me.toast(&m)
        });
    }

    /// Claude Code refuses to start in a folder it does not trust yet: open `claude` there once.
    fn open_trust_terminal(self: &Rc<Self>, game: &str) {
        let folder = {
            let ctx = self.ctx.borrow();
            games::find(&ctx.db, game)
                .ok()
                .flatten()
                .and_then(|g| rovibe_core::agents::start_folder(&ctx.config, &g).ok())
        };
        if let Some(f) = folder {
            self.terminals.open(
                tr!("Trust this folder"),
                &f,
                Some(vec![rovibe_core::agents::claude_bin()]),
                Some(game.to_string()),
                None,
            );
            self.toast(tr!("Accept the trust prompt in the new tab, quit Claude (/exit), then start the agent again"));
        }
    }

    /// Shows an agent's session in a tab (`rovibe agent attach`), or selects its tab.
    fn open_agent(self: &Rc<Self>, id: i64) {
        self.show_screens();
        rovibe_core::agents::mark_seen(&self.ctx.borrow().paths, id, true);
        if let Some(t) = self.terminals.of_agent(id) {
            self.terminals.select_terminal(&t);
            return;
        }
        let a = rovibe_core::agents::get(&self.ctx.borrow().db, id);
        let a = match a {
            Ok(a) => a,
            Err(e) => return self.toast(&format!("{e:#}")),
        };
        let cwd = a
            .worktree
            .as_ref()
            .or(a.cwd.as_ref())
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(rovibe_core::util::home_dir);
        let argv = vec![
            crate::studio_page::rovibe_bin()
                .to_string_lossy()
                .into_owned(),
            "agent".into(),
            "attach".into(),
            id.to_string(),
        ];
        self.terminals
            .open(&a.name, &cwd, Some(argv), a.game.clone(), Some(id));
        self.refresh_sidebar();
    }

    /// The employees' screens: the Team page's third view.
    fn show_screens(&self) {
        self.stack.set_visible_child_name("team");
        self.team.show_screens();
    }

    fn screens_shown(&self) -> bool {
        self.stack.visible_child_name().as_deref() == Some("team") && self.team.screens_shown()
    }

    /// The tiles button and actions follow the screens.
    fn screens_changed(&self) {
        let on = self.screens_shown();
        if let Some(group) = self.tile_button.parent() {
            group.set_visible(on);
        }
        for a in self.tile_actions.borrow().iter() {
            a.set_enabled(on);
        }
    }

    fn stop_agent(self: &Rc<Self>, id: i64) {
        let me = self.clone();
        run_rovibe(
            vec!["agent".into(), "stop".into(), id.to_string()],
            move |r| {
                match r {
                    Ok(v) => me.toast(&tr!(
                        "{v1} stopped · its conversation is kept, click it to resume",
                        v1 = v["name"].as_str().unwrap_or("agent")
                    )),
                    Err(e) => me.toast(&e),
                }
                if let Some(t) = me.terminals.of_agent(id) {
                    me.terminals.close(&t);
                }
                me.refresh_sidebar();
            },
        );
    }

    /// Archives an agent (a running one is stopped first; its conversation is kept) and closes its tab.
    fn archive_agent(self: &Rc<Self>, id: i64) {
        let me = self.clone();
        run_rovibe(
            vec!["agent".into(), "archive".into(), id.to_string()],
            move |r| {
                match r {
                    Ok(v) => me.toast(&tr!("{v1} archived · under Archived at the bottom of its game; write to it to bring it back", v1 = v["name"].as_str().unwrap_or("agent"))),
                    Err(e) => me.toast(&e),
                }
                if let Some(t) = me.terminals.of_agent(id) {
                    me.terminals.close(&t);
                }
                me.refresh_sidebar();
            },
        );
    }

    fn unarchive_agent(self: &Rc<Self>, id: i64) {
        let me = self.clone();
        run_rovibe(
            vec!["agent".into(), "unarchive".into(), id.to_string()],
            move |r| {
                if let Err(e) = r {
                    me.toast(&e);
                }
                me.refresh_sidebar();
            },
        );
    }

    /// Asks, then deletes an agent for good.
    fn delete_agent(self: &Rc<Self>, id: i64) {
        let a = match rovibe_core::agents::get(&self.ctx.borrow().db, id) {
            Ok(a) => a,
            Err(e) => return self.toast(&format!("{e:#}")),
        };
        let d = adw::AlertDialog::new(
            Some(&tr!("Delete the agent « {name} »?", name = a.name)),
            Some(&tr!(
                "{v1}It leaves RoVibe and Claude Code's list of background sessions for good: this \
                 cannot be undone. To only hide it, use Archive instead.\n\nClaude Code still keeps \
                 the conversation's transcript in its own history (claude --resume).",
                v1 = if a.is_active() {
                    tr!("It is still running: it is stopped first. ")
                } else {
                    ""
                }
            )),
        );
        d.add_responses(&[("cancel", tr!("Cancel")), ("delete", tr!("Delete"))]);
        d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        let me = self.clone();
        d.connect_response(None, move |_, r| {
            if r != "delete" {
                return;
            }
            let me = me.clone();
            run_rovibe(
                vec!["agent".into(), "delete".into(), id.to_string()],
                move |r| {
                    match r {
                        Ok(v) => {
                            let name = v["name"].as_str().unwrap_or("agent");
                            let notes: Vec<&str> = v["notes"]
                                .as_array()
                                .map(|n| n.iter().filter_map(|x| x.as_str()).collect())
                                .unwrap_or_default();
                            if notes.is_empty() {
                                me.toast(&tr!("{name} deleted", name));
                            } else {
                                me.toast(&tr!(
                                    "{name} deleted · {v1}",
                                    name,
                                    v1 = notes.join(" · ")
                                ));
                            }
                        }
                        Err(e) => me.toast(&e),
                    }
                    if let Some(t) = me.terminals.of_agent(id) {
                        me.terminals.close(&t);
                    }
                    me.refresh_sidebar();
                },
            );
        });
        d.present(Some(&self.window));
    }

    fn terminal_row(&self, t: &crate::terminals::TabInfo) -> SideRow {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        b.add_css_class("rv-agent");
        let dot = gtk::Label::new(Some("●"));
        dot.add_css_class("rv-dot-working");
        let l = gtk::Label::new(Some(&t.title));
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        b.append(&dot);
        b.append(&l);
        self.sidebar.append(&b);
        SideRow::Terminal(t.terminal.clone())
    }

    fn refresh_status(&self) {
        let ctx = self.ctx.borrow();
        let env = ctx.config.default_environment();
        self.status_env.set_text(&match env {
            Some(e) => tr!(
                "Env: {name} ({v2})",
                name = e.name,
                v2 = rovibe_core::util::display_path(&e.root_path())
            ),
            None => tr!("Env: none").into(),
        });
        let holder = |res: Resource| -> String {
            let held = rovibe_core::locks::holders(&ctx.db, res).unwrap_or_default();
            if held.is_empty() {
                return tr!("free").into();
            }
            let n = ctx.lock_holders(res);
            let names = held
                .iter()
                .map(|l| {
                    tr!(
                        "{h} ({v1} min left)",
                        h = l.holder_label,
                        v1 = ((l.deadline() - rovibe_core::util::now()).max(0) + 59) / 60
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            if n > 1 {
                format!("{names} · {}/{n}", held.len())
            } else {
                names
            }
        };
        self.status_studio
            .set_text(&tr!("Studio: {v1}", v1 = holder(Resource::Studio)));
        self.status_gpu
            .set_text(&tr!("GPU: {v1}", v1 = holder(Resource::Gpu)));
        let queued: i64 = ctx
            .db
            .query_row("SELECT count(*) FROM lock_queue", [], |r| r.get(0))
            .unwrap_or(0);
        self.status_queue.set_text(&if queued == 0 {
            tr!("Queue: empty").to_string()
        } else {
            tr!("Queue: {queued}", queued)
        });
        self.studio.refresh(
            &ctx,
            self.selected_game.borrow().as_deref(),
            std::process::id(),
        );
    }

    /// Debounced refresh after a database change made by another process.
    fn refresh_soon(self: &Rc<Self>) {
        if self.refresh_pending.replace(true) {
            return;
        }
        let me = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || {
            me.refresh_pending.set(false);
            me.refresh_status();
            me.refresh_assets();
            me.refresh_agents();
            if me.stack.visible_child_name().as_deref() == Some("mcp") {
                me.mcp.refresh();
            }
            me.after_status();
        });
    }

    /// While a lock is held, refresh once a minute (time left) and reap what expired or lost its owner.
    /// Nothing runs when no lock is held.
    fn after_status(self: &Rc<Self>) {
        let (any, needs_reap) = {
            let ctx = self.ctx.borrow();
            let st = rovibe_core::locks::status(&ctx.db).ok();
            let any = st
                .as_ref()
                .is_some_and(|s| !s.locks.is_empty() || !s.queue.is_empty());
            let now = rovibe_core::util::now();
            let needs = st.as_ref().is_some_and(|s| {
                s.locks
                    .iter()
                    .any(|l| now >= l.deadline() || !l.owner().is_alive())
            });
            (any, needs)
        };
        if needs_reap && !self.reaping.replace(true) {
            let me = self.clone();
            run_rovibe(vec!["lock".into(), "reap".into()], move |_| {
                me.reaping.set(false);
            });
        }
        if any && !self.tick_pending.replace(true) {
            let me = self.clone();
            glib::timeout_add_seconds_local_once(30, move || {
                me.tick_pending.set(false);
                me.refresh_status();
                me.after_status();
            });
        }
    }

    fn studio_action(self: &Rc<Self>, a: StudioAction) {
        let me_pid = std::process::id().to_string();
        let game = self.selected_game.borrow().clone();
        match a {
            StudioAction::Take(res) => {
                let mut args = vec![
                    "lock".into(),
                    "acquire".into(),
                    res.to_string(),
                    "--owner-pid".into(),
                    me_pid,
                    "--as".into(),
                    "user".into(),
                ];
                if let Some(g) = game {
                    args.extend(["--game".into(), g]);
                }
                let me = self.clone();
                run_rovibe(args, move |r| {
                    me.toast(&match r {
                        Ok(v) if v["outcome"] == "acquired" => tr!("You hold {res}", res),
                        Ok(v) if v["outcome"] == "already_held" => {
                            tr!("You already hold {res}", res)
                        }
                        Ok(v) => tr!(
                            "{res} is busy: you would be #{v1} in line",
                            res,
                            v1 = v["position"]
                        ),
                        Err(e) => e,
                    });
                    me.refresh_status();
                    me.after_status();
                });
            }
            StudioAction::Release(res) => {
                let me = self.clone();
                self.toast(&tr!("Releasing {res}…", res));
                run_rovibe(
                    vec![
                        "lock".into(),
                        "release".into(),
                        res.to_string(),
                        "--owner-pid".into(),
                        me_pid,
                    ],
                    move |r| {
                        me.toast(&match r {
                            Ok(v) => match v["session_end"]["backup"]["path"].as_str() {
                                Some(p) => tr!("{res} released · world backed up to {p}", res, p),
                                None => tr!("{res} released", res),
                            },
                            Err(e) => e,
                        });
                        me.refresh_status();
                    },
                );
            }
            StudioAction::Break(lock) => self.confirm_break(*lock),
            StudioAction::SetHolders(res, n) => {
                let r = {
                    let mut ctx = self.ctx.borrow_mut();
                    // From the file: a change made meanwhile from the command line is kept.
                    if let Ok(c) = rovibe_core::Config::load_or_default(&ctx.paths.config_file()) {
                        ctx.config = c;
                    }
                    ctx.config.locks.set_holders(res, n);
                    ctx.save_config()
                };
                match r {
                    Ok(()) => self.toast(&match res {
                        Resource::Studio => tr!("Studio: {n} at once", n),
                        Resource::Gpu => tr!("GPU: {n} at once", n),
                    }),
                    Err(e) => self.toast(&format!("{e:#}")),
                }
                // Not from inside the spin row's own signal: the page is rebuilt.
                let me = self.clone();
                glib::idle_add_local_once(move || {
                    me.refresh_status();
                    me.after_status();
                });
            }
            StudioAction::Open(target) => {
                let Some(game) = game else {
                    self.toast(tr!("Select a game first"));
                    return;
                };
                self.toast(&tr!("Opening {game} ({target}) in Studio…", game, target));
                let me = self.clone();
                let switch = move || {
                    let me2 = me.clone();
                    run_rovibe(
                        vec![
                            "studio".into(),
                            "switch".into(),
                            "--game".into(),
                            game.clone(),
                            format!("--{target}"),
                            "--owner-pid".into(),
                            std::process::id().to_string(),
                        ],
                        move |r| {
                            me2.toast(&match r {
                                Ok(v) => tr!(
                                    "{v1} {v2} · studio_id {v3}",
                                    v1 = if v["reused"] == true {
                                        tr!("Already open:")
                                    } else {
                                        tr!("Opened")
                                    },
                                    v2 = v["name"].as_str().unwrap_or(""),
                                    v3 = v["studio_id"].as_str().unwrap_or("")
                                ),
                                Err(e) => e,
                            });
                            me2.refresh_status();
                        },
                    );
                };
                // Take the studio lock as the user first (no-op if this window holds it).
                let me = self.clone();
                run_rovibe(
                    vec![
                        "lock".into(),
                        "acquire".into(),
                        "studio".into(),
                        "--owner-pid".into(),
                        me_pid,
                        "--as".into(),
                        "user".into(),
                    ],
                    move |r| match r {
                        Ok(v) if v["outcome"] == "acquired" || v["outcome"] == "already_held" => {
                            me.refresh_status();
                            me.after_status();
                            switch()
                        }
                        Ok(v) => me.toast(&tr!(
                            "Studio is busy: you would be #{v1} in line",
                            v1 = v["position"]
                        )),
                        Err(e) => me.toast(&e),
                    },
                );
            }
        }
    }

    fn confirm_break(self: &Rc<Self>, lock: rovibe_core::locks::Lock) {
        let res = lock.resource;
        let d = adw::AlertDialog::new(
            Some(&tr!(
                "Break the {res} lock of {holder_label}?",
                res,
                holder_label = lock.holder_label
            )),
            Some(if res == Resource::Studio {
                tr!(
                    "The agent holding it loses Studio at once. The open place is saved and the world backed up; Studio stays open."
                )
            } else {
                tr!("The agent holding the GPU loses it at once.")
            }),
        );
        d.add_responses(&[("cancel", tr!("Cancel")), ("break", tr!("Break"))]);
        d.set_response_appearance("break", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        let me = self.clone();
        d.connect_response(None, move |_, r| {
            if r != "break" {
                return;
            }
            let owner = lock.owner();
            let done = {
                let ctx = me.ctx.borrow();
                rovibe_core::locks::release(
                    &ctx.db,
                    res,
                    rovibe_core::locks::Release::Break(owner),
                    "user",
                )
            };
            match done {
                Ok(l) => {
                    rovibe_core::locks::disarm_timer(&l);
                    me.toast(&tr!(
                        "{res} lock of {holder_label} broken",
                        res,
                        holder_label = l.holder_label
                    ));
                    if res == Resource::Studio {
                        let me2 = me.clone();
                        run_rovibe(
                            vec![
                                "studio".into(),
                                "end".into(),
                                "--owner-pid".into(),
                                owner.pid.to_string(),
                                "--owner-start".into(),
                                owner.starttime.to_string(),
                            ],
                            move |_| me2.refresh_status(),
                        );
                    }
                }
                Err(e) => me.toast(&format!("{e:#}")),
            }
            me.refresh_status();
        });
        d.present(Some(&self.window));
    }

    /// Releases the locks this window holds (called when it closes), so Studio is never closed under
    /// the user's feet because the window went away.
    pub fn release_own_locks(&self) {
        let mine: Vec<Resource> = {
            let ctx = self.ctx.borrow();
            rovibe_core::locks::status(&ctx.db)
                .map(|s| {
                    s.locks
                        .iter()
                        .filter(|l| l.owner_pid == std::process::id())
                        .map(|l| l.resource)
                        .collect()
                })
                .unwrap_or_default()
        };
        for res in mine {
            let _ = std::process::Command::new(crate::studio_page::rovibe_bin())
                .args(["lock", "release", res.as_str(), "--owner-pid"])
                .arg(std::process::id().to_string())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }

    /// Opens a shell in the best folder of a game: code, else the game folder, else the environment root.
    fn new_terminal(self: &Rc<Self>, game: Option<String>) {
        let game = game
            .or_else(|| self.selected_game.borrow().clone())
            .filter(|s| !s.is_empty());
        let (cwd, title) = {
            let ctx = self.ctx.borrow();
            let home = rovibe_core::util::home_dir();
            match game
                .as_deref()
                .and_then(|s| games::find(&ctx.db, s).ok().flatten())
            {
                Some(g) => {
                    let f = games::folders(&ctx.config, &g);
                    let cwd = [f.get("code"), f.get("game")]
                        .into_iter()
                        .flatten()
                        .find(|p| p.is_dir())
                        .cloned()
                        .or_else(|| {
                            ctx.config
                                .environment(&g.environment)
                                .map(|e| e.root_path())
                                .filter(|p| p.is_dir())
                        })
                        .unwrap_or(home);
                    (cwd, tr!("{name} · shell", name = g.name))
                }
                None => (
                    ctx.config
                        .default_environment()
                        .map(|e| e.root_path())
                        .filter(|p| p.is_dir())
                        .unwrap_or(home),
                    "shell".to_string(),
                ),
            }
        };
        self.show_screens();
        self.terminals.open(&title, &cwd, None, game, None);
    }
}

/// The sidebar's second line for an agent.
fn agent_line(a: &rovibe_core::agents::Agent) -> String {
    match a.state.as_str() {
        "working" => a
            .task
            .clone()
            .map(|t| tr!("working · {t}", t))
            .unwrap_or_else(|| tr!("working").into()),
        "waiting" | "blocked" => a
            .waiting_for
            .clone()
            .unwrap_or_else(|| tr!("needs you").into()),
        "done" => a.last_message.clone().unwrap_or_else(|| tr!("done").into()),
        "failed" => format!(
            "{}{}",
            tr!("failed"),
            a.last_message
                .as_ref()
                .map(|m| format!(" · {m}"))
                .unwrap_or_default()
        ),
        s => s.to_string(),
    }
}

/// "3 min ago" style age of a Unix timestamp.
pub fn ago(at: i64) -> String {
    let d = (rovibe_core::util::now() - at).max(0);
    match d {
        0..60 => tr!("just now").into(),
        60..3600 => tr!("{v1} min ago", v1 = d / 60),
        3600..86400 => tr!("{v1} h ago", v1 = d / 3600),
        _ => tr!("{v1} days ago", v1 = d / 86400),
    }
}
