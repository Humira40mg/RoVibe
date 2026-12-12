//! The game design interview (docs/GDD.md): a window with one page per section of questions. Every
//! answer can be typed or dictated (the microphone button of a field, or the push-to-talk key); the AI proposes
//! options for a question, drafts what is missing, reviews a section or the whole design (vague,
//! incoherent, risky answers, with a better proposal and follow-up questions), and finally writes the
//! game design document into the game's docs folder. The user decides: AI text counts once confirmed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::config::Config;
use rovibe_core::games::Game;
use rovibe_core::gdd::{self, Interview};
use rovibe_core::{Paths, games, voice};

use crate::dialogs::Shared;

/// The page after the sections: global review and the document.
const FINISH: &str = "finish";
/// Sections drafted at once by "Fill in everything".
const PARALLEL_DRAFTS: usize = 4;

struct Card {
    view: gtk::TextView,
    state: gtk::Label,
    confirm: gtk::Button,
    comments: gtk::Box,
    options: gtk::Box,
    ideas: gtk::Button,
}

/// What to do once a draft is in (the next section of "fill in everything").
type Then = Rc<dyn Fn(&Rc<St>)>;

struct Rec {
    child: std::process::Child,
    id: String,
    button: gtk::ToggleButton,
}

struct St {
    ctx: Shared,
    game: Game,
    lang: &'static str,
    iv: RefCell<Interview>,
    window: adw::Window,
    toasts: adw::ToastOverlay,
    title: adw::WindowTitle,
    sidebar: gtk::ListBox,
    side_counts: RefCell<Vec<(String, gtk::Label)>>,
    page: gtk::Box,
    current: RefCell<String>,
    cards: RefCell<HashMap<String, Card>>,
    busy: Cell<u32>,
    spinner: gtk::Spinner,
    busy_label: gtk::Label,
    save_src: RefCell<Option<glib::SourceId>>,
    /// Text is being set by RoVibe, not typed: the change handlers ignore it.
    loading: Cell<bool>,
    rec: RefCell<Option<Rec>>,
}

thread_local! {
    /// One window per game, so that two windows never save over each other.
    static OPEN: RefCell<HashMap<String, Weak<St>>> = RefCell::new(HashMap::new());
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_xalign(0.0);
    l.set_selectable(false);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

/// A small coloured word beside a title (never wrapped).
fn badge(text: &str) -> gtk::Label {
    let l = label(text, &["accent", "caption"]);
    l.set_wrap(false);
    l
}

fn button(text: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    if !tip.is_empty() {
        b.set_tooltip_text(Some(tip));
    }
    b
}

/// Opens the interview of `slug` (or brings its window to the front).
pub fn open(parent: Option<&gtk::Window>, ctx: Shared, slug: &str) {
    if let Some(st) = OPEN.with(|o| o.borrow().get(slug).and_then(Weak::upgrade)) {
        st.window.present();
        return;
    }
    let loaded = {
        let c = ctx.borrow();
        games::get(&c.db, slug).and_then(|g| {
            let iv = gdd::load(&c.config, &g)?;
            Ok((g, iv, gdd::lang(&c.config)))
        })
    };
    let (game, iv, lang) = match loaded {
        Ok(x) => x,
        Err(e) => {
            let d = adw::AlertDialog::new(Some("Game design document"), Some(&format!("{e:#}")));
            d.add_response("ok", "OK");
            d.present(parent);
            return;
        }
    };
    let t = |en: &'static str, fr: &'static str| gdd::tr(lang, en, fr).to_string();

    let window = adw::Window::builder()
        .title(format!("{} — Game design", game.name))
        .default_width(1180)
        .default_height(860)
        .build();
    if let Some(p) = parent {
        window.set_transient_for(Some(p));
    }
    let title = adw::WindowTitle::new(&format!("{} — Game design", game.name), "");
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&title));
    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let busy_label = gtk::Label::new(None);
    busy_label.add_css_class("dim-label");
    busy_label.set_visible(false);
    let voice_status = gtk::Label::new(None);
    voice_status.add_css_class("dim-label");
    header.pack_end(&voice_status);
    header.pack_start(&spinner);
    header.pack_start(&busy_label);

    let sidebar = gtk::ListBox::new();
    sidebar.add_css_class("navigation-sidebar");
    sidebar.set_selection_mode(gtk::SelectionMode::Single);
    let side_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&sidebar)
        .width_request(270)
        .build();

    let page = gtk::Box::new(gtk::Orientation::Vertical, 14);
    page.set_margin_top(18);
    page.set_margin_bottom(36);
    page.set_margin_start(18);
    page.set_margin_end(18);
    let content = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .child(
            &adw::Clamp::builder()
                .maximum_size(860)
                .tightening_threshold(700)
                .child(&page)
                .build(),
        )
        .build();
    let split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    split.append(&side_scroll);
    split.append(&gtk::Separator::new(gtk::Orientation::Vertical));
    split.append(&content);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&split));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&toasts));
    window.set_content(Some(&view));

    let st = Rc::new(St {
        ctx: ctx.clone(),
        game,
        lang,
        iv: RefCell::new(iv),
        window: window.clone(),
        toasts,
        title,
        sidebar: sidebar.clone(),
        side_counts: RefCell::default(),
        page,
        current: RefCell::new(String::new()),
        cards: RefCell::default(),
        busy: Cell::new(0),
        spinner,
        busy_label,
        save_src: RefCell::default(),
        loading: Cell::new(false),
        rec: RefCell::default(),
    });
    OPEN.with(|o| {
        o.borrow_mut()
            .insert(st.game.slug.clone(), Rc::downgrade(&st))
    });

    // Sidebar: the sections, then the finish page.
    let mut keys = vec![];
    for s in gdd::sections() {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name = label(s.title(lang), &[]);
        name.set_hexpand(true);
        let count = gtk::Label::new(None);
        count.add_css_class("dim-label");
        count.add_css_class("caption");
        row.append(&name);
        row.append(&count);
        sidebar.append(&row);
        st.side_counts.borrow_mut().push((s.id.clone(), count));
        keys.push(s.id.clone());
    }
    {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let name = label(
            &t(
                "Review and write the document",
                "Relire et écrire le document",
            ),
            &["heading"],
        );
        name.set_hexpand(true);
        row.append(&name);
        row.append(&gtk::Image::from_icon_name("document-edit-symbolic"));
        row.set_margin_top(10);
        sidebar.append(&row);
        keys.push(FINISH.into());
    }
    {
        let me = Rc::downgrade(&st);
        sidebar.connect_row_selected(move |_, row| {
            let (Some(me), Some(row)) = (me.upgrade(), row) else {
                return;
            };
            if let Some(k) = keys.get(row.index() as usize)
                && *me.current.borrow() != *k
            {
                me.show(k);
            }
        });
    }

    // Push-to-talk key: the text goes into the field being edited.
    {
        let me = Rc::downgrade(&st);
        let tst = Rc::downgrade(&st);
        crate::ptt::install(
            &window,
            ctx.clone(),
            voice_status,
            Rc::new(move |text: &str| {
                if let Some(me) = me.upgrade() {
                    me.put_in_focus(text);
                }
            }),
            Rc::new(move |m: &str| {
                if let Some(me) = tst.upgrade() {
                    me.toast(m);
                }
            }),
        );
    }

    {
        let me = st.clone();
        window.connect_close_request(move |_| {
            me.stop_recording(false);
            me.flush();
            OPEN.with(|o| o.borrow_mut().remove(&me.game.slug));
            glib::Propagation::Proceed
        });
    }

    // Start where the user is: the idea first, then the first section not finished.
    let start = {
        let iv = st.iv.borrow();
        if iv.text("idea.dump").trim().is_empty() {
            "idea".to_string()
        } else {
            gdd::sections()
                .iter()
                .find(|s| {
                    let (d, t) = iv.progress_of(s);
                    d < t
                })
                .map(|s| s.id.clone())
                .unwrap_or_else(|| FINISH.into())
        }
    };
    st.refresh_progress();
    st.select(&start);
    window.present();
    // Screenshot hook: open a question.
    if let Ok(id) = std::env::var("ROVIBE_GDD_FOCUS") {
        let b = st.jump_row(&id, "");
        b.emit_clicked();
    }
}

impl St {
    fn t(&self, en: &'static str, fr: &'static str) -> String {
        gdd::tr(self.lang, en, fr).to_string()
    }

    fn toast(&self, msg: &str) {
        let t = adw::Toast::new(msg);
        t.set_use_markup(false);
        t.set_timeout(6);
        self.toasts.add_toast(t);
    }

    /// Selects a page in the sidebar (which shows it).
    fn select(self: &Rc<Self>, key: &str) {
        let idx = if key == FINISH {
            gdd::sections().len()
        } else {
            gdd::sections()
                .iter()
                .position(|s| s.id == key)
                .unwrap_or(0)
        };
        if let Some(row) = self.sidebar.row_at_index(idx as i32) {
            if self.sidebar.selected_row().as_ref() == Some(&row) {
                self.show(key);
            } else {
                self.sidebar.select_row(Some(&row));
            }
        }
    }

    // ------------------------------------------------------------------------------- saving

    fn changed(self: &Rc<Self>) {
        if let Some(s) = self.save_src.borrow_mut().take() {
            s.remove();
        }
        let me = Rc::downgrade(self);
        let src = glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
            if let Some(me) = me.upgrade() {
                me.save_src.borrow_mut().take();
                me.save();
            }
        });
        *self.save_src.borrow_mut() = Some(src);
    }

    fn save(&self) {
        let r = {
            let c = self.ctx.borrow();
            gdd::save(&c.config, &self.game, &self.iv.borrow())
        };
        if let Err(e) = r {
            self.toast(&format!("{}: {e:#}", self.t("Not saved", "Pas enregistré")));
        }
    }

    fn flush(&self) {
        if let Some(s) = self.save_src.borrow_mut().take() {
            s.remove();
        }
        self.save();
    }

    fn refresh_progress(&self) {
        let iv = self.iv.borrow();
        for (id, l) in self.side_counts.borrow().iter() {
            if let Some(s) = gdd::section(id) {
                let (d, t) = iv.progress_of(s);
                l.set_text(&if d == t {
                    "✓".to_string()
                } else {
                    format!("{d}/{t}")
                });
            }
        }
        let (d, t) = iv.progress();
        self.title.set_subtitle(&format!(
            "{d}/{t} {}",
            self.t("answers confirmed", "réponses validées")
        ));
    }

    // ------------------------------------------------------------------------------- the AI

    fn busy(&self, delta: i32, what: &str) {
        let n = (self.busy.get() as i32 + delta).max(0) as u32;
        self.busy.set(n);
        self.spinner.set_visible(n > 0);
        self.spinner.set_spinning(n > 0);
        self.busy_label.set_visible(n > 0);
        if n > 0 && !what.is_empty() {
            self.busy_label.set_text(what);
        }
    }

    /// Runs `job` in a thread with a copy of the interview; `done` gets its result on the main loop.
    fn ai<T: Send + 'static>(
        self: &Rc<Self>,
        what: String,
        job: impl FnOnce(&Config, &Paths, &Interview, &Game) -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&Rc<St>, anyhow::Result<T>) + 'static,
    ) {
        let (cfg, paths) = {
            let c = self.ctx.borrow();
            (c.config.clone(), c.paths.clone())
        };
        let iv = self.iv.borrow().clone();
        let g = self.game.clone();
        self.busy(1, &what);
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || job(&cfg, &paths, &iv, &g))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the AI's thread stopped")));
            me.busy(-1, "");
            done(&me, r);
        });
    }

    fn ideas(self: &Rc<Self>, id: &str) {
        if let Some(c) = self.cards.borrow().get(id) {
            c.ideas.set_sensitive(false);
            clear(&c.options);
            c.options.append(&label(
                &self.t(
                    "The AI is looking for options…",
                    "L'IA cherche des options…",
                ),
                &["dim-label"],
            ));
        }
        let id2 = id.to_string();
        self.ai(
            self.t("Looking for options…", "Recherche d'options…"),
            move |cfg, paths, iv, g| gdd::options(cfg, paths, iv, &g.name, &id2),
            {
                let id = id.to_string();
                move |me, r| me.show_options(&id, r)
            },
        );
    }

    fn show_options(self: &Rc<Self>, id: &str, r: anyhow::Result<gdd::Options>) {
        let cards = self.cards.borrow();
        let Some(c) = cards.get(id) else {
            if let Err(e) = r {
                self.toast(&format!("{e:#}"));
            }
            return;
        };
        c.ideas.set_sensitive(true);
        clear(&c.options);
        let o = match r {
            Ok(o) => o,
            Err(e) => {
                c.options.append(&label(&format!("{e:#}"), &["error"]));
                return;
            }
        };
        if !o.note.is_empty() {
            c.options.append(&label(&o.note, &["warning"]));
        }
        for p in o.options {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
            b.add_css_class("card");
            b.set_margin_top(4);
            let inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
            inner.set_margin_top(10);
            inner.set_margin_bottom(10);
            inner.set_margin_start(12);
            inner.set_margin_end(12);
            let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let t = label(&p.title, &["heading"]);
            t.set_hexpand(true);
            head.append(&t);
            if p.recommended {
                head.append(&badge(&self.t("Recommended", "Recommandé")));
            }
            inner.append(&head);
            let a = label(&p.answer, &[]);
            a.set_selectable(true);
            inner.append(&a);
            if !p.why.is_empty() {
                inner.append(&label(&p.why, &["dim-label", "caption"]));
            }
            let pick = button(&self.t("Choose this one", "Choisir celle-ci"), "");
            pick.set_halign(gtk::Align::End);
            pick.add_css_class("suggested-action");
            let me = Rc::downgrade(self);
            let (id, text) = (id.to_string(), p.answer.clone());
            pick.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.iv.borrow_mut().set_ai(&id, &text, true);
                    me.after_ai_text(&id);
                    if let Some(c) = me.cards.borrow().get(&id) {
                        clear(&c.options);
                    }
                }
            });
            inner.append(&pick);
            b.append(&inner);
            c.options.append(&b);
        }
        let close = button(&self.t("Hide the options", "Masquer les options"), "");
        close.add_css_class("flat");
        close.set_halign(gtk::Align::Start);
        let opts = c.options.clone();
        close.connect_clicked(move |_| clear(&opts));
        c.options.append(&close);
    }

    /// The text of `id` was set from the AI: show it, save, count.
    fn after_ai_text(self: &Rc<Self>, id: &str) {
        let text = self.iv.borrow().text(id).to_string();
        if let Some(c) = self.cards.borrow().get(id) {
            self.loading.set(true);
            c.view.buffer().set_text(&text);
            self.loading.set(false);
        }
        self.update_card(id);
        self.refresh_progress();
        self.changed();
    }

    /// Drafts the unanswered questions of `section`.
    fn draft(self: &Rc<Self>, section: &str, then: Option<Then>) {
        let title = gdd::section(section)
            .map(|s| s.title(self.lang).to_string())
            .unwrap_or_default();
        let sec = section.to_string();
        self.ai(
            format!("{} « {title} »…", self.t("Drafting", "Brouillon")),
            move |cfg, paths, iv, g| gdd::draft(cfg, paths, iv, &g.name, &sec),
            {
                let section = section.to_string();
                move |me, r| {
                    match r {
                        Ok(d) => {
                            let mut n = 0;
                            {
                                let mut iv = me.iv.borrow_mut();
                                let d: std::collections::BTreeMap<String, String> = d;
                                for (id, text) in &d {
                                    // Never over what the user wrote meanwhile.
                                    if iv.text(id.as_str()).trim().is_empty() {
                                        iv.set_ai(id.as_str(), text.as_str(), false);
                                        n += 1;
                                    }
                                }
                            }
                            me.changed();
                            me.refresh_progress();
                            if *me.current.borrow() == section {
                                me.show(&section);
                            }
                            if then.is_none() && n > 0 {
                                me.toast(&format!(
                                    "{n} {}",
                                    me.t(
                                        "answers proposed: read them, change what you want, confirm each with ✓",
                                        "réponses proposées : lis-les, change ce que tu veux, valide chacune avec ✓"
                                    )
                                ));
                            }
                        }
                        Err(e) => me.toast(&format!("{title}: {e:#}")),
                    }
                    if let Some(f) = then {
                        f(me);
                    }
                }
            },
        );
    }

    /// Drafts every section, the vision first (the others build on it), then a few at a time.
    fn draft_all(self: &Rc<Self>) {
        let rest: Vec<String> = gdd::sections()
            .iter()
            .skip(2)
            .filter(|s| {
                let iv = self.iv.borrow();
                gdd::questions_of(&iv, s, "en")
                    .iter()
                    .any(|(id, _, _)| iv.text(id).trim().is_empty())
            })
            .map(|s| s.id.clone())
            .collect();
        let total = rest.len() + 1;
        let queue = Rc::new(RefCell::new(rest));
        let finished = Rc::new(Cell::new(0usize));
        let next: Rc<RefCell<Option<Then>>> = Rc::default();
        let step: Then = {
            let (queue, finished, next) = (queue.clone(), finished.clone(), next.clone());
            Rc::new(move |me: &Rc<St>| {
                finished.set(finished.get() + 1);
                if finished.get() >= total {
                    me.refresh_progress();
                    me.toast(&me.t(
                        "Every section has proposals: go through them in order, change what you want, confirm with ✓",
                        "Toutes les parties ont des propositions : parcours-les dans l'ordre, change ce que tu veux, valide avec ✓",
                    ));
                    return;
                }
                let s = queue.borrow_mut().pop();
                if let (Some(s), Some(n)) = (s, next.borrow().clone()) {
                    me.draft(&s, Some(n));
                }
            })
        };
        *next.borrow_mut() = Some(step.clone());
        queue.borrow_mut().reverse();
        let first = step.clone();
        let q2 = queue.clone();
        let start_rest: Then = Rc::new(move |me: &Rc<St>| {
            first(me);
            for _ in 1..PARALLEL_DRAFTS {
                let s = q2.borrow_mut().pop();
                if let Some(s) = s {
                    me.draft(&s, Some(first.clone()));
                }
            }
        });
        self.toast(&self.t(
            "The AI drafts every section from your idea: a few minutes. You can keep answering meanwhile.",
            "L'IA prépare toutes les parties à partir de ton idée : quelques minutes. Tu peux continuer à répondre pendant ce temps.",
        ));
        self.draft("vision", Some(start_rest));
    }

    fn review(self: &Rc<Self>, key: &str) {
        let k = key.to_string();
        let what = if key == "all" {
            self.t(
                "Reviewing the whole design…",
                "Relecture de tout le design…",
            )
        } else {
            self.t("Reviewing…", "Relecture…")
        };
        self.flush();
        self.ai(
            what,
            move |cfg, paths, iv, g| gdd::review(cfg, paths, iv, &g.name, &k),
            {
                let key = key.to_string();
                move |me, r| match r {
                    Ok(r) => {
                        let added = me.iv.borrow_mut().apply_review(&key, r);
                        me.changed();
                        me.refresh_progress();
                        let cur = me.current.borrow().clone();
                        if cur == key || (key == "all" && cur == FINISH) || key == "all" {
                            me.show(&cur);
                        }
                        let issues = me.iv.borrow().reviews[&key]
                            .items
                            .iter()
                            .filter(|i| i.level != "ok")
                            .count();
                        me.toast(&format!(
                            "{}: {issues} {}, {} {}",
                            me.t("Review done", "Relecture faite"),
                            me.t("point(s) to look at", "point(s) à regarder"),
                            added.len(),
                            me.t("new question(s)", "nouvelle(s) question(s)"),
                        ));
                    }
                    Err(e) => me.toast(&format!("{e:#}")),
                }
            },
        );
    }

    fn write_document(self: &Rc<Self>) {
        self.flush();
        let done = Arc::new(AtomicUsize::new(0));
        let n = gdd::parts().len();
        let d2 = done.clone();
        let me_w = Rc::downgrade(self);
        let tick = glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
            let Some(me) = me_w.upgrade() else {
                return glib::ControlFlow::Break;
            };
            me.busy_label.set_text(&format!(
                "{} {}/{n}…",
                me.t("Writing the document", "Rédaction du document"),
                d2.load(Ordering::SeqCst)
            ));
            glib::ControlFlow::Continue
        });
        let tick = Rc::new(RefCell::new(Some(tick)));
        self.ai(
            self.t("Writing the document…", "Rédaction du document…"),
            move |cfg, paths, _iv, g| {
                gdd::write(cfg, paths, g, &|d, _| done.store(d, Ordering::SeqCst))
            },
            move |me, r| {
                if let Some(t) = tick.borrow_mut().take() {
                    t.remove();
                }
                match r {
                    Ok(w) => {
                        // The written document's name and date (answers stay as they are here).
                        let disk = {
                            let c = me.ctx.borrow();
                            gdd::load(&c.config, &me.game)
                        };
                        if let Ok(d) = disk {
                            let mut iv = me.iv.borrow_mut();
                            iv.output = d.output;
                            iv.written_at = d.written_at;
                        }
                        me.toast(&format!(
                            "{} {} — {}",
                            me.t("Written:", "Écrit :"),
                            rovibe_core::util::display_path(&w.path),
                            me.t(
                                "the game's agents get it when they start",
                                "les agents du jeu le reçoivent à leur démarrage"
                            )
                        ));
                        if *me.current.borrow() == FINISH {
                            me.show(FINISH);
                        }
                    }
                    Err(e) => me.toast(&format!("{e:#}")),
                }
            },
        );
    }

    // ------------------------------------------------------------------------------- dictation

    fn put_in_focus(&self, text: &str) {
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        if let Some(v) = focus.and_downcast::<gtk::TextView>() {
            insert_spoken(&v, text);
        } else {
            self.window.clipboard().set_text(text);
            self.toast(&self.t(
                "Dictated text copied: click in an answer first",
                "Texte dicté copié : clique d'abord dans une réponse",
            ));
        }
    }

    fn toggle_recording(self: &Rc<Self>, id: &str, b: &gtk::ToggleButton) {
        let recording_this = self.rec.borrow().as_ref().is_some_and(|r| r.id == id);
        if !b.is_active() {
            if recording_this {
                self.stop_recording(true);
            }
            return;
        }
        // Another field was recording: finish it first.
        self.stop_recording(true);
        let v = self.ctx.borrow().config.voice.clone();
        let missing = voice::dictation_missing(&v);
        if !missing.is_empty() {
            b.set_active(false);
            self.toast(&format!(
                "{} {} (docs/VOICE.md)",
                self.t(
                    "Dictation is not set up:",
                    "La dictée n'est pas installée :"
                ),
                missing.join("; ")
            ));
            return;
        }
        let wav = self.wav(id);
        match voice::start(&v, &wav) {
            Ok(child) => {
                b.set_icon_name("media-playback-stop-symbolic");
                b.add_css_class("destructive-action");
                *self.rec.borrow_mut() = Some(Rec {
                    child,
                    id: id.to_string(),
                    button: b.clone(),
                });
            }
            Err(e) => {
                b.set_active(false);
                self.toast(&format!("{e:#}"));
            }
        }
    }

    fn wav(&self, id: &str) -> PathBuf {
        self.ctx
            .borrow()
            .paths
            .state_dir
            .join("voice")
            .join(format!("gdd-{}-{id}.wav", self.game.slug))
    }

    /// Stops the recording; `transcribe`: the text goes into its field.
    fn stop_recording(self: &Rc<Self>, transcribe: bool) {
        let Some(r) = self.rec.borrow_mut().take() else {
            return;
        };
        r.button.remove_css_class("destructive-action");
        r.button.set_icon_name("audio-input-microphone-symbolic");
        if r.button.is_active() {
            r.button.set_active(false);
        }
        let wav = self.wav(&r.id);
        if !transcribe {
            voice::stop(r.child);
            let _ = std::fs::remove_file(&wav);
            return;
        }
        r.button.set_sensitive(false);
        let v = self.ctx.borrow().config.voice.clone();
        let me = self.clone();
        let (id, button, child) = (r.id, r.button, r.child);
        self.busy(1, &self.t("Transcribing…", "Transcription…"));
        glib::spawn_future_local(async move {
            let w2 = wav.clone();
            let res = gio::spawn_blocking(move || {
                voice::stop(child);
                let r = voice::transcribe(&v, &w2);
                let _ = std::fs::remove_file(&w2);
                r
            })
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the transcription stopped")));
            me.busy(-1, "");
            button.set_sensitive(true);
            match res {
                Ok(t) if t.trim().is_empty() => me.toast(&me.t("Nothing heard", "Rien entendu")),
                Ok(t) => {
                    let view = me.cards.borrow().get(&id).map(|c| c.view.clone());
                    match view {
                        Some(v) => insert_spoken(&v, &t),
                        None => {
                            // The page changed meanwhile: add it to the saved answer.
                            let old = me.iv.borrow().text(&id).to_string();
                            let new = join_spoken(&old, &t);
                            me.iv.borrow_mut().set_user(&id, &new);
                            me.changed();
                            me.refresh_progress();
                        }
                    }
                }
                Err(e) => me.toast(&format!("{e:#}")),
            }
        });
    }

    // ------------------------------------------------------------------------------- pages

    fn show(self: &Rc<Self>, key: &str) {
        self.flush();
        *self.current.borrow_mut() = key.to_string();
        self.cards.borrow_mut().clear();
        clear(&self.page);
        if key == FINISH {
            return self.show_finish();
        }
        let Some(s) = gdd::section(key) else { return };
        let lang = self.lang;
        self.page.append(&label(s.title(lang), &["title-1"]));
        self.page.append(&label(s.intro(lang), &["dim-label"]));

        // Actions on the whole section.
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_margin_top(4);
        if s.id == "idea" {
            let fill = button(
                &self.t("✨ Fill in everything from my idea", "✨ Pré-remplir tout à partir de mon idée"),
                &self.t(
                    "The AI proposes an answer to every question that has none; you then read, change and confirm them",
                    "L'IA propose une réponse à chaque question vide ; tu les lis, les changes et les valides ensuite",
                ),
            );
            fill.add_css_class("suggested-action");
            fill.set_sensitive(!self.iv.borrow().text("idea.dump").trim().is_empty());
            let me = Rc::downgrade(self);
            fill.connect_clicked(move |b| {
                if let Some(me) = me.upgrade() {
                    b.set_sensitive(false);
                    me.flush();
                    me.draft_all();
                }
            });
            actions.append(&fill);
            self.page.append(&actions);
            self.page.append(&label(
                &self.t(
                    "Tip: press the microphone and talk, press again to stop. Or hold the push-to-talk key in any answer.",
                    "Astuce : appuie sur le micro et parle, appuie à nouveau pour arrêter. Ou maintiens la touche de dictée dans n'importe quelle réponse.",
                ),
                &["dim-label", "caption"],
            ));
        } else {
            let (empty, unconfirmed) = {
                let iv = self.iv.borrow();
                let qs = gdd::questions_of(&iv, s, "en");
                (
                    qs.iter().any(|(id, _, _)| iv.text(id).trim().is_empty()),
                    qs.iter().any(|(id, _, _)| {
                        iv.answer(id)
                            .is_some_and(|a| !a.confirmed && !a.text.trim().is_empty())
                    }),
                )
            };
            let draft = button(
                &self.t("✨ Propose the missing answers", "✨ Proposer les réponses manquantes"),
                &self.t(
                    "The AI drafts the empty answers from everything you said; you confirm each one",
                    "L'IA rédige les réponses vides à partir de tout ce que tu as dit ; tu valides chacune",
                ),
            );
            draft.set_sensitive(empty);
            let me = Rc::downgrade(self);
            let sid = s.id.clone();
            draft.connect_clicked(move |b| {
                if let Some(me) = me.upgrade() {
                    b.set_sensitive(false);
                    me.flush();
                    me.draft(&sid, None);
                }
            });
            let review = button(
                &self.t("🔍 Review this section", "🔍 Faire relire cette partie"),
                &self.t(
                    "The AI looks for vague, incoherent or risky answers, proposes better ones and asks what is missing",
                    "L'IA cherche les réponses vagues, incohérentes ou risquées, propose mieux et pose les questions manquantes",
                ),
            );
            let me = Rc::downgrade(self);
            let sid = s.id.clone();
            review.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.review(&sid);
                }
            });
            actions.append(&draft);
            actions.append(&review);
            if unconfirmed {
                let all = button(
                    &self.t(
                        "✓ Confirm every proposal here",
                        "✓ Valider toutes les propositions ici",
                    ),
                    &self.t(
                        "Only once you have read them",
                        "Seulement une fois que tu les as lues",
                    ),
                );
                all.add_css_class("flat");
                let me = Rc::downgrade(self);
                let sid = s.id.clone();
                all.connect_clicked(move |_| {
                    if let Some(me) = me.upgrade() {
                        let ids: Vec<String> = {
                            let iv = me.iv.borrow();
                            gdd::section(&sid)
                                .map(|s| gdd::questions_of(&iv, s, "en"))
                                .unwrap_or_default()
                                .into_iter()
                                .map(|q| q.0)
                                .collect()
                        };
                        for id in ids {
                            me.iv.borrow_mut().confirm(&id, true);
                        }
                        me.changed();
                        me.refresh_progress();
                        me.show(&sid);
                    }
                });
                actions.append(&all);
            }
            self.page.append(&actions);
            if let Some(r) = self.iv.borrow().reviews.get(&s.id)
                && !r.summary.is_empty()
            {
                self.page.append(&self.review_box(r));
            }
        }

        let qs = gdd::questions_of(&self.iv.borrow(), s, lang);
        for (id, text, help) in qs {
            let follow = gdd::question(&id).is_none();
            let card = self.card(&s.id, &id, &text, &help, follow);
            self.page.append(&card);
        }

        // Next section.
        let idx = gdd::sections()
            .iter()
            .position(|x| x.id == s.id)
            .unwrap_or(0);
        let (next_key, next_title) = match gdd::sections().get(idx + 1) {
            Some(n) => (n.id.clone(), n.title(lang).to_string()),
            None => (
                FINISH.to_string(),
                self.t(
                    "Review and write the document",
                    "Relire et écrire le document",
                ),
            ),
        };
        let next = button(&format!("{next_title} →"), "");
        next.set_halign(gtk::Align::End);
        next.set_margin_top(8);
        let me = Rc::downgrade(self);
        next.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.select(&next_key);
            }
        });
        self.page.append(&next);
    }

    fn review_box(&self, r: &gdd::Review) -> gtk::Box {
        let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
        b.add_css_class("card");
        let inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
        inner.set_margin_top(10);
        inner.set_margin_bottom(10);
        inner.set_margin_start(12);
        inner.set_margin_end(12);
        inner.append(&label(
            &self.t("The AI's review", "Relecture de l'IA"),
            &["heading"],
        ));
        inner.append(&label(&r.summary, &[]));
        b.append(&inner);
        b
    }

    /// One question: its text, why it matters, the answer, and its buttons.
    fn card(
        self: &Rc<Self>,
        section: &str,
        id: &str,
        text: &str,
        help: &str,
        follow: bool,
    ) -> gtk::Box {
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.add_css_class("card");
        let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
        b.set_margin_top(12);
        b.set_margin_bottom(12);
        b.set_margin_start(14);
        b.set_margin_end(14);
        outer.append(&b);

        let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let q = label(text, &["heading"]);
        q.set_hexpand(true);
        head.append(&q);
        if follow {
            head.append(&badge(&self.t("AI question", "Question de l'IA")));
            let rm = gtk::Button::from_icon_name("user-trash-symbolic");
            rm.add_css_class("flat");
            rm.set_tooltip_text(Some(&self.t(
                "Remove this question (it is not needed)",
                "Retirer cette question (pas utile)",
            )));
            let me = Rc::downgrade(self);
            let (id2, sec) = (id.to_string(), section.to_string());
            rm.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.iv.borrow_mut().remove_followup(&id2);
                    me.changed();
                    me.refresh_progress();
                    me.show(&sec);
                }
            });
            head.append(&rm);
        }
        b.append(&head);
        if !help.is_empty() {
            b.append(&label(help, &["dim-label", "caption"]));
        }

        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(10)
            .right_margin(10)
            .accepts_tab(false)
            .build();
        view.add_css_class("card");
        view.set_size_request(-1, if id == "idea.dump" { 260 } else { 84 });
        self.loading.set(true);
        view.buffer().set_text(self.iv.borrow().text(id));
        self.loading.set(false);
        b.append(&view);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let state = gtk::Label::new(None);
        state.set_xalign(0.0);
        state.set_hexpand(true);
        state.add_css_class("caption");
        let mic = gtk::ToggleButton::new();
        mic.set_icon_name("audio-input-microphone-symbolic");
        mic.set_tooltip_text(Some(&self.t(
            "Dictate: press, talk, press again (local whisper.cpp)",
            "Dicter : appuie, parle, appuie à nouveau (whisper.cpp en local)",
        )));
        let ideas = button(
            &self.t("💡 Ideas", "💡 Idées"),
            &self.t(
                "Three options from the AI for this question, fitted to the rest of your game",
                "Trois options de l'IA pour cette question, adaptées au reste de ton jeu",
            ),
        );
        let confirm = button(
            &self.t("✓ Confirm", "✓ Valider"),
            &self.t(
                "Keep the AI's proposal as your answer",
                "Garder la proposition de l'IA comme réponse",
            ),
        );
        confirm.add_css_class("suggested-action");
        row.append(&state);
        row.append(&mic);
        if id != "idea.dump" {
            row.append(&ideas);
        }
        row.append(&confirm);
        b.append(&row);

        let comments = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let options = gtk::Box::new(gtk::Orientation::Vertical, 6);
        b.append(&comments);
        b.append(&options);

        {
            let me = Rc::downgrade(self);
            let id = id.to_string();
            let is_idea = id == "idea.dump";
            view.buffer().connect_changed(move |buf| {
                let Some(me) = me.upgrade() else { return };
                if me.loading.get() {
                    return;
                }
                let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
                me.iv.borrow_mut().set_user(&id, text.as_str());
                me.update_card(&id);
                me.refresh_progress();
                me.changed();
                if is_idea {
                    // The "fill in everything" button follows the idea.
                    me.refresh_fill_button(!text.trim().is_empty());
                }
            });
        }
        {
            let me = Rc::downgrade(self);
            let id = id.to_string();
            mic.connect_toggled(move |b| {
                if let Some(me) = me.upgrade() {
                    me.toggle_recording(&id, b);
                }
            });
        }
        {
            let me = Rc::downgrade(self);
            let id = id.to_string();
            ideas.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.flush();
                    me.ideas(&id);
                }
            });
        }
        {
            let me = Rc::downgrade(self);
            let id = id.to_string();
            confirm.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.iv.borrow_mut().confirm(&id, true);
                    me.update_card(&id);
                    me.refresh_progress();
                    me.changed();
                }
            });
        }
        self.cards.borrow_mut().insert(
            id.to_string(),
            Card {
                view,
                state,
                confirm,
                comments,
                options,
                ideas,
            },
        );
        self.update_card(id);
        self.render_comments(section, id);
        outer
    }

    fn refresh_fill_button(&self, on: bool) {
        // The first button of the idea page's action row.
        let mut c = self.page.first_child();
        while let Some(w) = c {
            if let Some(b) = w.downcast_ref::<gtk::Box>()
                && let Some(btn) = b.first_child().and_downcast::<gtk::Button>()
            {
                btn.set_sensitive(on && self.busy.get() == 0);
                return;
            }
            c = w.next_sibling();
        }
    }

    fn update_card(&self, id: &str) {
        let cards = self.cards.borrow();
        let Some(c) = cards.get(id) else { return };
        let a = self.iv.borrow().answer(id).cloned().unwrap_or_default();
        for cl in ["success", "warning", "error"] {
            c.state.remove_css_class(cl);
        }
        let (text, class, confirm) = if a.text.trim().is_empty() {
            (self.t("To answer", "À répondre"), "error", false)
        } else if !a.confirmed {
            (
                self.t(
                    "Proposed by the AI: read it, change it if you want, confirm",
                    "Proposé par l'IA : lis, modifie si tu veux, valide",
                ),
                "warning",
                true,
            )
        } else if a.by_ai {
            (
                self.t(
                    "✓ Confirmed (AI proposal)",
                    "✓ Validé (proposition de l'IA)",
                ),
                "success",
                false,
            )
        } else {
            (self.t("✓ Your answer", "✓ Ta réponse"), "success", false)
        };
        c.state.set_text(&text);
        c.state.add_css_class(class);
        c.confirm.set_visible(confirm);
    }

    fn render_comments(self: &Rc<Self>, section: &str, id: &str) {
        let cards = self.cards.borrow();
        let Some(c) = cards.get(id) else { return };
        clear(&c.comments);
        let items: Vec<gdd::ReviewItem> = self
            .iv
            .borrow()
            .comments_for(section, id)
            .into_iter()
            .cloned()
            .collect();
        for i in items {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 4);
            b.add_css_class("card");
            let inner = gtk::Box::new(gtk::Orientation::Vertical, 4);
            inner.set_margin_top(8);
            inner.set_margin_bottom(8);
            inner.set_margin_start(12);
            inner.set_margin_end(12);
            let (word, class) = match i.level.as_str() {
                "incoherent" => (self.t("Incoherent", "Incohérent"), "error"),
                "risky" => (self.t("Risky", "Risqué"), "warning"),
                "missing" => (self.t("Missing", "Manquant"), "warning"),
                _ => (self.t("Too vague", "Trop vague"), "warning"),
            };
            inner.append(&label(&format!("{word} — {}", i.comment), &[class]));
            let btns = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            btns.set_halign(gtk::Align::End);
            if let Some(sug) = &i.suggestion {
                let s = label(sug, &["dim-label"]);
                s.set_selectable(true);
                inner.append(&s);
                let take = button(
                    &self.t("Use this proposal", "Prendre cette proposition"),
                    "",
                );
                take.add_css_class("suggested-action");
                let me = Rc::downgrade(self);
                let (id2, sug, sec) = (id.to_string(), sug.clone(), section.to_string());
                take.connect_clicked(move |_| {
                    if let Some(me) = me.upgrade() {
                        me.iv.borrow_mut().set_ai(&id2, &sug, true);
                        me.iv.borrow_mut().clear_comments(&id2);
                        me.after_ai_text(&id2);
                        me.render_comments(&sec, &id2);
                    }
                });
                btns.append(&take);
            }
            let keep = button(&self.t("Keep mine", "Garder la mienne"), "");
            keep.add_css_class("flat");
            let me = Rc::downgrade(self);
            let (id2, sec) = (id.to_string(), section.to_string());
            keep.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.iv.borrow_mut().clear_comments(&id2);
                    me.changed();
                    me.render_comments(&sec, &id2);
                }
            });
            btns.append(&keep);
            inner.append(&btns);
            b.append(&inner);
            c.comments.append(&b);
        }
    }

    fn show_finish(self: &Rc<Self>) {
        let (missing, written, output, global) = {
            let iv = self.iv.borrow();
            (
                iv.missing(),
                iv.written_at,
                iv.output.clone(),
                iv.reviews.get("all").cloned(),
            )
        };
        self.page.append(&label(
            &self.t(
                "Review and write the document",
                "Relire et écrire le document",
            ),
            &["title-1"],
        ));
        self.page.append(&label(
            &self.t(
                "The global review looks for contradictions between sections (income against prices, pacing against content, server size against modes…). The document is written once every answer is confirmed; it goes to the game's context documents, which its agents read.",
                "La relecture globale cherche les contradictions entre les parties (revenus face aux prix, rythme face au contenu, taille des serveurs face aux modes…). Le document s'écrit quand toutes les réponses sont validées ; il rejoint les documents de contexte du jeu, que ses agents lisent.",
            ),
            &["dim-label"],
        ));

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let review = button(
            &self.t("🔍 Review the whole design", "🔍 Relire tout le design"),
            "",
        );
        let me = Rc::downgrade(self);
        review.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.review("all");
            }
        });
        let write = button(
            &if written.is_some() {
                self.t("📝 Write the document again", "📝 Réécrire le document")
            } else {
                self.t(
                    "📝 Write the game design document",
                    "📝 Écrire le game design document",
                )
            },
            &self.t(
                "A few minutes: the AI writes each part in parallel",
                "Quelques minutes : l'IA rédige les parties en parallèle",
            ),
        );
        write.add_css_class("suggested-action");
        write.set_sensitive(missing.is_empty());
        let me = Rc::downgrade(self);
        write.connect_clicked(move |b| {
            if let Some(me) = me.upgrade() {
                b.set_sensitive(false);
                me.write_document();
            }
        });
        actions.append(&review);
        actions.append(&write);
        self.page.append(&actions);

        if let (Some(at), Some(out)) = (written, output.as_ref()) {
            let docs = {
                let c = self.ctx.borrow();
                rovibe_core::docs::dir(&c.config, &self.game).ok()
            };
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let (y, m, d, h, mi, _) = rovibe_core::util::civil(at);
            row.append(&label(
                &format!(
                    "{} docs/{out} ({y:04}-{m:02}-{d:02} {h:02}:{mi:02} UTC)",
                    self.t("Last written:", "Dernière version :")
                ),
                &[],
            ));
            if let Some(p) = docs.map(|d| d.join(out)) {
                let open = button(&self.t("Open", "Ouvrir"), "");
                open.add_css_class("flat");
                let win = self.window.clone();
                open.connect_clicked(move |_| {
                    gtk::FileLauncher::new(Some(&gio::File::for_path(&p))).launch(
                        Some(&win),
                        gio::Cancellable::NONE,
                        |_| {},
                    );
                });
                row.append(&open);
            }
            self.page.append(&row);
        }

        if let Some(r) = global {
            self.page.append(&self.review_box(&r));
            let items: Vec<_> = r.items.iter().filter(|i| i.level != "ok").collect();
            if !items.is_empty() {
                self.page.append(&label(
                    &self.t(
                        "Each point also shows under its question, with the proposed fix:",
                        "Chaque point s'affiche aussi sous sa question, avec la correction proposée :",
                    ),
                    &["dim-label"],
                ));
            }
            for i in items {
                let q = i.question.clone().unwrap_or_default();
                self.page.append(&self.jump_row(&q, &i.comment));
            }
        }

        if missing.is_empty() {
            self.page.append(&label(
                &self.t(
                    "✓ Every question has a confirmed answer.",
                    "✓ Toutes les questions ont une réponse validée.",
                ),
                &["success"],
            ));
        } else {
            self.page.append(&label(
                &format!(
                    "{} {}",
                    missing.len(),
                    self.t(
                        "question(s) still need a confirmed answer:",
                        "question(s) attendent encore une réponse validée :"
                    )
                ),
                &["heading"],
            ));
            for (_, id) in missing.iter().take(60) {
                let text = self.question_text(id);
                self.page.append(&self.jump_row(id, &text));
            }
        }
    }

    fn question_text(&self, id: &str) -> String {
        gdd::question(id)
            .map(|(_, q)| q.text(self.lang).to_string())
            .or_else(|| {
                self.iv
                    .borrow()
                    .followups
                    .iter()
                    .find(|f| f.id == id)
                    .map(|f| f.text.clone())
            })
            .unwrap_or_else(|| id.to_string())
    }

    /// A line that opens the question `id` when clicked.
    fn jump_row(self: &Rc<Self>, id: &str, text: &str) -> gtk::Button {
        let section = gdd::question(id).map(|(s, _)| s.id.clone()).or_else(|| {
            self.iv
                .borrow()
                .followups
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.section.clone())
        });
        let title = section
            .as_deref()
            .and_then(gdd::section)
            .map(|s| s.title(self.lang).to_string())
            .unwrap_or_default();
        let l = label(&format!("{title} — {text}"), &[]);
        let b = gtk::Button::new();
        b.set_child(Some(&l));
        b.add_css_class("flat");
        let me = Rc::downgrade(self);
        let id = id.to_string();
        b.connect_clicked(move |_| {
            let Some(me) = me.upgrade() else { return };
            let Some(sec) = section.clone() else { return };
            me.select(&sec);
            let me2 = me.clone();
            let id = id.clone();
            glib::idle_add_local_once(move || {
                if let Some(c) = me2.cards.borrow().get(&id) {
                    c.view.grab_focus();
                }
            });
        });
        b
    }
}

/// Puts dictated text at the cursor, with a space before it when needed.
fn insert_spoken(v: &gtk::TextView, text: &str) {
    let buf = v.buffer();
    let at = buf.iter_at_mark(&buf.get_insert());
    let mut before = at;
    let needs_space = before.backward_char() && !before.char().is_whitespace();
    let t = if needs_space {
        format!(" {}", text.trim())
    } else {
        text.trim().to_string()
    };
    buf.insert_at_cursor(&t);
    v.grab_focus();
}

fn join_spoken(old: &str, new: &str) -> String {
    let old = old.trim_end();
    if old.is_empty() {
        new.trim().to_string()
    } else {
        format!("{old} {}", new.trim())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn spoken_text_is_joined() {
        assert_eq!(super::join_spoken("", " hello "), "hello");
        assert_eq!(super::join_spoken("A boat.", "Big one"), "A boat. Big one");
    }
}
