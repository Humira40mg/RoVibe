//! Header bar: the app's logo (left) and the connected Roblox account's headshot (right).
//!
//! The account comes from `rovibe_core::account` (setting `[roblox] account`, else the owner of the
//! first API key). It is read once at start (cached for 12 h) and when the account is changed here.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use rovibe_core::account::{self, Account};

use crate::dialogs::Shared;

const ICON_SVG: &[u8] = include_bytes!("../../../packaging/icons/io.github.humira40mg.RoVibe.svg");

/// The RoVibe logo at header size (the embedded SVG; the installed icon if it cannot be decoded).
pub fn logo() -> gtk::Image {
    let image = match gdk::Texture::from_bytes(&glib::Bytes::from_static(ICON_SVG)) {
        Ok(t) => gtk::Image::from_paintable(Some(&t)),
        Err(_) => gtk::Image::from_icon_name(crate::APP_ID),
    };
    image.set_pixel_size(26);
    image.set_tooltip_text(Some("RoVibe"));
    image.set_margin_start(4);
    image.set_margin_end(4);
    image
}

pub struct AccountButton {
    pub button: gtk::MenuButton,
    ctx: Shared,
    small: adw::Avatar,
    big: adw::Avatar,
    title: gtk::Label,
    subtitle: gtk::Label,
    source: gtk::Label,
    entry: gtk::Entry,
    error: gtk::Label,
    profile: gtk::Button,
    use_button: gtk::Button,
    url: std::cell::RefCell<Option<String>>,
}

impl AccountButton {
    pub fn new(ctx: Shared) -> Rc<AccountButton> {
        let small = adw::Avatar::new(26, None, true);
        let big = adw::Avatar::new(72, None, true);
        let title = gtk::Label::builder().css_classes(["title-3"]).build();
        let subtitle = gtk::Label::builder().css_classes(["dim-label"]).build();
        let source = gtk::Label::builder()
            .css_classes(["dim-label", "caption"])
            .wrap(true)
            .max_width_chars(34)
            .justify(gtk::Justification::Center)
            .build();
        let entry = gtk::Entry::builder()
            .placeholder_text(tr!("Roblox username or user id"))
            .hexpand(true)
            .build();
        let use_button = gtk::Button::with_label(tr!("Use"));
        use_button.add_css_class("suggested-action");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&entry);
        row.append(&use_button);
        let error = gtk::Label::builder()
            .css_classes(["error", "caption"])
            .wrap(true)
            .max_width_chars(34)
            .visible(false)
            .build();
        let profile = gtk::Button::with_label(tr!("Open the Roblox profile"));
        profile.add_css_class("flat");
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(10)
            .margin_end(10)
            .width_request(260)
            .build();
        body.append(&big);
        body.append(&title);
        body.append(&subtitle);
        body.append(&source);
        body.append(&profile);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        body.append(&row);
        body.append(&error);
        let popover = gtk::Popover::builder().child(&body).build();
        let button = gtk::MenuButton::builder()
            .child(&small)
            .popover(&popover)
            .tooltip_text(tr!("Roblox account"))
            .build();
        button.add_css_class("flat");
        button.add_css_class("rv-account");

        let me = Rc::new(AccountButton {
            button,
            ctx,
            small,
            big,
            title,
            subtitle,
            source,
            entry,
            error,
            profile,
            use_button,
            url: Default::default(),
        });
        me.show(None);

        let m = me.clone();
        me.use_button.connect_clicked(move |_| m.change());
        let m = me.clone();
        me.entry.connect_activate(move |_| m.change());
        let m = me.clone();
        me.profile.connect_clicked(move |b| {
            if let Some(url) = m.url.borrow().clone() {
                let w = b.root().and_downcast::<gtk::Window>();
                gtk::UriLauncher::new(&url).launch(w.as_ref(), gio::Cancellable::NONE, |_| {});
            }
        });
        // Show the cached account at once, then refresh it in the background if it is old.
        {
            let c = me.ctx.borrow();
            if let Some(a) = account::cached(&c.paths, &c.config) {
                me.show(Some(&a));
            }
        }
        me.load(false);
        me
    }

    fn load(self: &Rc<Self>, refresh: bool) {
        let (paths, cfg) = {
            let c = self.ctx.borrow();
            (c.paths.clone(), c.config.clone())
        };
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || account::current(&paths, &cfg, refresh))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the lookup stopped")));
            match r {
                Ok(a) => me.show(a.as_ref()),
                // Offline with nothing cached: keep the placeholder, say why in the popover.
                Err(e) => me.set_error(Some(&format!("{e:#}"))),
            }
        });
    }

    fn change(self: &Rc<Self>) {
        let value = self.entry.text().trim().trim_start_matches('@').to_string();
        let (paths, mut cfg) = {
            let c = self.ctx.borrow();
            (c.paths.clone(), c.config.clone())
        };
        cfg.roblox.account = value.clone();
        self.use_button.set_sensitive(false);
        self.set_error(None);
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || {
                if !value.is_empty() {
                    account::lookup(&value)?;
                }
                account::current(&paths, &cfg, true).map(|a| (a, value))
            })
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the lookup stopped")));
            me.use_button.set_sensitive(true);
            match r {
                Ok((a, value)) => {
                    let saved = {
                        let mut c = me.ctx.borrow_mut();
                        c.config.roblox.account = value;
                        let path = c.paths.config_file();
                        c.config.save(&path)
                    };
                    match saved {
                        Ok(()) => {
                            me.entry.set_text("");
                            me.show(a.as_ref());
                        }
                        Err(e) => me.set_error(Some(&format!("{e:#}"))),
                    }
                }
                Err(e) => me.set_error(Some(&format!("{e:#}"))),
            }
        });
    }

    fn set_error(&self, e: Option<&str>) {
        self.error.set_label(e.unwrap_or(""));
        self.error.set_visible(e.is_some());
    }

    fn show(&self, a: Option<&Account>) {
        let texture = a
            .and_then(|a| a.headshot.as_ref())
            .and_then(|p| gdk::Texture::from_filename(p).ok());
        for av in [&self.small, &self.big] {
            av.set_text(a.map(|a| a.display_name.as_str()));
            av.set_custom_image(texture.as_ref());
        }
        *self.url.borrow_mut() = a.map(Account::profile_url);
        self.profile.set_visible(a.is_some());
        match a {
            Some(a) => {
                self.button
                    .set_tooltip_text(Some(&format!("{} (@{})", a.display_name, a.name)));
                self.title.set_label(&a.display_name);
                self.subtitle.set_label(&format!("@{}", a.name));
                self.subtitle.set_visible(true);
                let src = match a.source.strip_prefix("key:") {
                    Some(k) => tr!("Owner of the « {k} » API key. Type another account below to show it instead.", k),
                    None => tr!("Change it below; leave it empty and press Use to go back to the owner of your API key.").into(),
                };
                self.source.set_label(&src);
                self.entry
                    .set_placeholder_text(Some(tr!("Another username or user id")));
            }
            None => {
                self.button.set_tooltip_text(Some(tr!("Roblox account")));
                self.title.set_label(tr!("No Roblox account"));
                self.subtitle.set_visible(false);
                self.source.set_label(
                    tr!("Type your Roblox username to show your avatar here (an API key also tells RoVibe who you are)."),
                );
                self.entry
                    .set_placeholder_text(Some(tr!("Roblox username or user id")));
            }
        }
    }
}
