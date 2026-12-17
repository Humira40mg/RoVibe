//! "Health" page: what RoVibe relies on (health.rs), each with a light and, when RoVibe can fix it, a
//! button that runs the fix.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use rovibe_core::health::{self, Item, Level};
use rovibe_core::i18n::tr;
use rovibe_core::tr;

use crate::dialogs::Shared;
use crate::studio_page::run_rovibe;

pub struct HealthPage {
    pub root: gtk::Widget,
    ctx: Shared,
    toast: Rc<dyn Fn(&str)>,
    body: gtk::Box,
    summary: gtk::Label,
}

fn light(level: Level) -> gtk::Image {
    let (icon, class) = match level {
        Level::Ok => ("emblem-ok-symbolic", "success"),
        Level::Warn => ("dialog-warning-symbolic", "warning"),
        Level::Bad => ("dialog-error-symbolic", "error"),
        Level::Off => ("media-playback-pause-symbolic", "dim-label"),
    };
    let i = gtk::Image::from_icon_name(icon);
    i.add_css_class(class);
    i
}

impl HealthPage {
    pub fn new(ctx: Shared, toast: Rc<dyn Fn(&str)>) -> Rc<HealthPage> {
        let summary = gtk::Label::new(None);
        summary.add_css_class("rv-title");
        summary.add_css_class("title-2");
        summary.set_xalign(0.0);
        summary.set_wrap(true);
        let refresh = gtk::Button::with_label(tr!("Check again"));
        refresh.add_css_class("pill");
        refresh.set_valign(gtk::Align::Center);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        summary.set_hexpand(true);
        head.append(&summary);
        head.append(&refresh);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 18);
        outer.append(&head);
        outer.append(&body);
        let root = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(820)
                    .child(&outer)
                    .margin_top(18)
                    .margin_bottom(24)
                    .margin_start(18)
                    .margin_end(18)
                    .build(),
            )
            .build();
        let page = Rc::new(HealthPage {
            root: root.upcast(),
            ctx,
            toast,
            body,
            summary,
        });
        {
            let p = page.clone();
            refresh.connect_clicked(move |_| p.refresh());
        }
        {
            // Checked each time the page is shown.
            let p = Rc::downgrade(&page);
            page.root.connect_map(move |_| {
                if let Some(p) = p.upgrade() {
                    p.refresh();
                }
            });
        }
        page
    }

    /// Checks everything again (away from the window's thread: the embedding server may be slow).
    pub fn refresh(self: &Rc<Self>) {
        let (cfg, paths) = {
            let c = self.ctx.borrow();
            (c.config.clone(), c.paths.clone())
        };
        self.summary.set_text(tr!("Checking…"));
        let me = self.clone();
        glib::spawn_future_local(async move {
            let items = gio::spawn_blocking(move || {
                let conn = rovibe_core::Ctx::open().ok();
                health::check(&cfg, &paths, conn.as_ref().map(|c| &c.db))
            })
            .await
            .unwrap_or_default();
            me.show(&items);
        });
    }

    fn show(self: &Rc<Self>, items: &[Item]) {
        while let Some(c) = self.body.first_child() {
            self.body.remove(&c);
        }
        self.summary.set_text(match health::worst(items) {
            Level::Ok => tr!("Everything RoVibe needs is here."),
            Level::Warn => tr!("RoVibe works, but some things would make it better."),
            _ => tr!("Something RoVibe needs is missing."),
        });
        let mut group: Option<(&str, adw::PreferencesGroup)> = None;
        for i in items {
            if group.as_ref().map(|(g, _)| *g) != Some(i.group) {
                let g = adw::PreferencesGroup::builder().title(tr(i.group)).build();
                self.body.append(&g);
                group = Some((i.group, g));
            }
            let row = adw::ActionRow::builder()
                .title(tr(i.name))
                .subtitle(glib::markup_escape_text(&i.detail).as_str())
                .subtitle_lines(3)
                .build();
            row.add_prefix(&light(i.level));
            if let Some((label, args)) = &i.fix {
                let b = gtk::Button::with_label(tr(label));
                b.set_valign(gtk::Align::Center);
                b.add_css_class("pill");
                let (me, args) = (self.clone(), args.clone());
                b.connect_clicked(move |b| {
                    b.set_sensitive(false);
                    let me = me.clone();
                    run_rovibe(args.clone(), move |r| {
                        if let Err(e) = r {
                            (me.toast)(&e);
                        }
                        me.refresh();
                    });
                });
                row.add_suffix(&b);
            }
            if let Some((_, g)) = &group {
                g.add(&row);
            }
        }
    }
}
