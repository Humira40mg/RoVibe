//! Publishing to players (plan §8): only here, in the window, by you.
//!
//! The dialog shows what will be published (the world with the game's code merged in,
//! `rovibe_core::place_build`; a place without scripts is never sent) and asks for one confirmation, backs the
//! world up, then sends it as
//! a Published version with the same `agent-save` key agents use for Saved versions (Roblox's place publishing
//! endpoint, `versionType=Published`, needs only `universe-places:write`). This crate is the only one that can
//! ask for a Published version; the `rovibe` binary (CLI, MCP, gateway) does not link it.
//!
//! `/publish` on Discord comes here too: the bot is a process this window started, and asks through the pipe
//! between them ([`answer_bot`], discord.rs). It gets the same check, and publishes only what that check
//! looked at, once, after the owner pressed the button.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use adw::prelude::*;
use anyhow::{Context, bail};
use gtk::{gio, glib};
use rovibe_core::games::{self, Game};
use rovibe_core::place_build::{self, Prepared};
use rovibe_core::places;
use rovibe_core::{Config, Paths};

use crate::dialogs::Shared;

/// The key used: the one agents save with.
const KEY: &str = "agent-save";

/// Sends `file` as the Published version of the place; returns Roblox's version number.
pub(crate) fn send_published(
    base: &str,
    universe: i64,
    place: i64,
    file: &Path,
    key: &str,
) -> anyhow::Result<i64> {
    let mut body =
        std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let xml = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("rbxlx"));
    if xml {
        // Roblox has been seen rejecting XML places that end with a newline.
        while body.last().is_some_and(|b| b.is_ascii_whitespace()) {
            body.pop();
        }
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let url =
        format!("{base}/universes/v1/{universe}/places/{place}/versions?versionType=Published");
    let mut r = agent
        .post(&url)
        .header("x-api-key", key)
        .header(
            "Content-Type",
            if xml {
                "application/xml"
            } else {
                "application/octet-stream"
            },
        )
        .send(&body[..])
        .context("cannot reach Roblox")?;
    let status = r.status().as_u16();
    let text = r.body_mut().read_to_string().unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    if status >= 400 {
        let msg = v["message"]
            .as_str()
            .or_else(|| v["errors"][0]["message"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| text.chars().take(200).collect());
        match status {
            401 | 403 => bail!(
                "Roblox refused the key ({status}): {msg}. Publishing needs a key created from your own account \
                 (group keys cannot) with the universe-places system, write operation, for this experience"
            ),
            _ => bail!("HTTP {status}: {msg}"),
        }
    }
    v["versionNumber"]
        .as_i64()
        .with_context(|| format!("unexpected answer from Roblox: {text}"))
}

fn publish_live(
    paths: &Paths,
    cfg: &Config,
    g: &Game,
    key: &str,
) -> anyhow::Result<(i64, Prepared)> {
    let place = g.place_id.context("the game has no place id")?;
    let universe = match g.universe_id {
        Some(u) => u,
        None => {
            places::universe_of(place)?.context("Roblox does not know this place's experience")?
        }
    };
    // Assembled again (reused when nothing changed since the dialog opened).
    let p = place_build::prepare(paths, cfg, g, None)?;
    let v = send_published(
        &rovibe_core::stats::api_base(),
        universe,
        place,
        &p.file,
        key,
    )?;
    Ok((v, p))
}

/// What the dialog found before anything is sent.
struct CheckState {
    prepared: Prepared,
    cloud: Option<rovibe_core::drift::Check>,
    cloud_error: Option<String>,
    /// Work found only on Roblox that RoVibe brought into the world before the check (cloud_merge).
    pulled: Option<rovibe_core::cloud_merge::Pulled>,
    /// Why it could not.
    pull_error: Option<String>,
}

/// The world with its code, and the cloud check. When the check finds work only on Roblox that it could
/// compare (the key reads versions), that work is first brought into the world (`[sync] merge`), unless
/// Studio has the world open, then everything is checked again.
fn check_and_merge(
    paths: &rovibe_core::Paths,
    cfg: &rovibe_core::Config,
    g: &Game,
) -> anyhow::Result<CheckState> {
    let p = place_build::prepare(paths, cfg, g, None)?;
    let cloud = rovibe_core::drift::run(paths, cfg, g, &p.file);
    let mergeable = cloud
        .as_ref()
        .ok()
        .and_then(|c| c.as_ref())
        .is_some_and(|c| c.blocked && c.lost.as_ref().is_some_and(|l| !l.is_empty()));
    let mut st = CheckState {
        cloud: cloud.as_ref().ok().cloned().flatten(),
        cloud_error: cloud.err().map(|e| format!("{e:#}")),
        prepared: p,
        pulled: None,
        pull_error: None,
    };
    if !mergeable || !cfg.sync.merge {
        return Ok(st);
    }
    let conn = rovibe_core::db::open(&paths.db_file())?;
    if rovibe_core::cloud_merge::world_open_in_studio(&conn, g.id) {
        st.pull_error = Some(
            tr!("Studio has the world open, so RoVibe cannot bring this work into it now: it does so by itself \
             the next time an agent opens the world, or close the world in Studio and open this window again.")
                .into(),
        );
        return Ok(st);
    }
    match rovibe_core::cloud_merge::pull(paths, cfg, &conn, g) {
        Ok(pulled) => {
            st.pulled = pulled;
            let p = place_build::prepare(paths, cfg, g, None)?;
            let cloud = rovibe_core::drift::run(paths, cfg, g, &p.file);
            st.cloud = cloud.as_ref().ok().cloned().flatten();
            st.cloud_error = cloud.err().map(|e| format!("{e:#}"));
            st.prepared = p;
        }
        Err(e) => st.pull_error = Some(format!("{e:#}")),
    }
    Ok(st)
}

/// The check's notes, without those about a missing permission when the hint explains it.
fn notes(c: &rovibe_core::drift::Check) -> Vec<String> {
    let hint = c.key_hint().is_some();
    c.notes
        .iter()
        .filter(|n| !hint || !(n.contains("lacks the") || n.starts_with("no key to read")))
        .cloned()
        .collect()
}

/// What RoVibe brought in from Roblox before checking, or why it could not.
fn brought_in(st: &CheckState) -> Vec<String> {
    let mut extra: Vec<String> = vec![];
    if let Some(p) = st.pulled.as_ref().filter(|p| !p.merged.is_empty()) {
        extra.push(tr!("Brought into the world from Roblox (v{cloud_version}): {summary} — the world before is backed up{v3}.", cloud_version = p.cloud_version, summary = p.summary, v3 = p.backup
                .as_ref()
                .map(|b| format!(" ({})", b.display()))
                .unwrap_or_default()));
    }
    extra.extend(st.pull_error.clone());
    extra
}

/// Whether Studio has the game's world open: what is not saved there is not in the file.
fn studio_open(c: &rovibe_core::Ctx, g: &Game) -> bool {
    c.db.query_row(
        "SELECT count(*) FROM studio_session WHERE game_id = ?1 AND closed_at IS NULL AND kind = 'world'",
        [g.id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

/// The journal's detail of a publish.
fn journal_detail(
    version: i64,
    p: &Prepared,
    backup: Option<&Path>,
    cloud: Option<&rovibe_core::drift::Check>,
    busy: &[String],
) -> serde_json::Value {
    let mut detail = serde_json::json!({
        "version": version,
        "key": KEY,
        "file": p.file,
        "scripts": p.scripts,
        "code": p.code,
        "world": p.world,
        "world_modified_at": places::modified_at(&p.world),
        "cloud": cloud,
    });
    if let Some(b) = backup {
        detail["backup"] = serde_json::json!(b);
    }
    if cloud.is_some_and(|c| c.blocked) {
        detail["overwrote_cloud"] = serde_json::json!(true);
    }
    if !busy.is_empty() {
        detail["while_agents_work"] = serde_json::json!(busy);
    }
    detail
}

// ---------------------------------------------------------------------------------------------
// From Discord (docs/PUBLISH.md)

/// A check shown on Discord, waiting for the owner's button.
struct Shown {
    game: String,
    at: Instant,
    /// The file it looked at: name, size and time.
    file: Stamp,
}

type Stamp = (PathBuf, u64, Option<SystemTime>);

fn stamp(f: &Path) -> Stamp {
    let m = std::fs::metadata(f).ok();
    (
        f.to_path_buf(),
        m.as_ref().map_or(0, |m| m.len()),
        m.and_then(|m| m.modified().ok()),
    )
}

/// How long the button of a check works.
const BUTTON_FOR: Duration = Duration::from_secs(10 * 60);

/// The checks shown on Discord. Only a check made here can be published, once.
#[derive(Default)]
pub struct Checks(Mutex<HashMap<String, Shown>>);

impl Checks {
    fn put(&self, s: Shown) -> String {
        static N: AtomicU64 = AtomicU64::new(1);
        let id = format!(
            "{}-{}",
            rovibe_core::util::now(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, s| s.at.elapsed() < BUTTON_FOR);
        m.insert(id.clone(), s);
        id
    }

    fn take(&self, id: &str) -> Option<Shown> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .filter(|s| s.at.elapsed() < BUTTON_FOR)
    }
}

/// Answers the bot this window started: `{"do":"check","game":slug}` gives the lines to show and, when the
/// game can go out, the id of the check; `{"do":"publish","check":id}` publishes it.
pub fn answer_bot(checks: &Checks, ask: &serde_json::Value) -> serde_json::Value {
    let r = match ask["do"].as_str() {
        Some("check") => check_for_bot(checks, ask["game"].as_str().unwrap_or_default()),
        Some("publish") => publish_for_bot(checks, ask["check"].as_str().unwrap_or_default()),
        _ => Err(anyhow::anyhow!("unknown request")),
    };
    r.unwrap_or_else(|e| serde_json::json!({ "error": format!("{e:#}") }))
}

fn check_for_bot(checks: &Checks, slug: &str) -> anyhow::Result<serde_json::Value> {
    let c = rovibe_core::Ctx::open()?;
    let g = games::get(&c.db, slug)?;
    let no = |lines: Vec<String>| serde_json::json!({ "name": g.name, "lines": lines });
    if g.place_id.is_none() {
        return Ok(no(vec![format!(
            "❌ {}",
            tr!("no place id: set it in the game first")
        )]));
    }
    if rovibe_core::secrets::get(&c.paths, KEY)?.is_none() {
        return Ok(no(vec![format!(
            "❌ {}",
            tr!(
                "Publishing uses the key for saved versions: menu › API keys… › Saved versions (universe-places \
             system, write, for this experience, created from your own account)."
            )
        )]));
    }
    let st = check_and_merge(&c.paths, &c.config, &g)?;
    let mut lines = vec![format!("📦 {}", describe(&st.prepared))];
    let mut ok = true;
    match (&st.cloud, &st.cloud_error) {
        (Some(d), _) if d.blocked => {
            ok = false;
            lines.push(format!(
                "❌ {}",
                tr!("The place on Roblox has work the world does not have")
            ));
            lines.push(d.summary.clone());
            lines.extend(
                d.lost
                    .iter()
                    .flatten()
                    .take(10)
                    .map(|l| format!("- {}", rovibe_core::drift::describe(l))),
            );
            lines.extend(notes(d));
            lines.extend(d.key_hint());
            lines.push(
                tr!("Publishing would erase it, so it cannot be done from Discord: have it redone in the world, or publish from RoVibe's window.")
                    .into(),
            );
        }
        (Some(d), _) => lines.push(format!("☁️ {}", d.summary)),
        (None, Some(e)) => lines.push(format!("⚠️ {}", tr!("not checked: {e}", e))),
        (None, None) => {}
    }
    lines.extend(brought_in(&st));
    if studio_open(&c, &g) {
        lines.push(format!(
            "⚠️ {} {}",
            tr!("Studio has this world open"),
            tr!(
                "Unsaved changes in Studio are not in the file: save in Studio (or release the studio lock) first."
            )
        ));
    }
    let busy = rovibe_core::drift::busy(&c.db, g.id, None, None)?;
    if !busy.is_empty() {
        lines.push(format!(
            "⚠️ {}. {}",
            tr!("At work on this game: {v1}", v1 = busy.join(", ")),
            tr!(
                "Publishing sends the whole world and code folder, their unfinished work included."
            )
        ));
    }
    let mut out = serde_json::json!({ "name": g.name, "lines": lines, "busy": !busy.is_empty() });
    if ok {
        out["check"] = serde_json::json!(checks.put(Shown {
            game: g.slug.clone(),
            at: Instant::now(),
            file: stamp(&st.prepared.file),
        }));
    }
    Ok(out)
}

fn publish_for_bot(checks: &Checks, id: &str) -> anyhow::Result<serde_json::Value> {
    let shown = checks
        .take(id)
        .context(tr!("This check is too old: type /publish again."))?;
    let c = rovibe_core::Ctx::open()?;
    let g = games::get(&c.db, &shown.game)?;
    let key = rovibe_core::secrets::get(&c.paths, KEY)?
        .map(|(k, _)| k)
        .context(tr!("No key yet"))?;
    // What goes out is what the owner saw, and nobody saved on Roblox in between.
    let p = place_build::prepare(&c.paths, &c.config, &g, None)?;
    anyhow::ensure!(
        stamp(&p.file) == shown.file,
        "{}",
        tr!("The game changed since the check: type /publish again to see what would go out.")
    );
    let cloud = rovibe_core::drift::run(&c.paths, &c.config, &g, &p.file)
        .ok()
        .flatten();
    if let Some(d) = cloud.as_ref().filter(|d| d.blocked) {
        bail!("{}", d.refusal());
    }
    let busy = rovibe_core::drift::busy(&c.db, g.id, None, None).unwrap_or_default();
    let backup = rovibe_core::worlds::backup(&c.db, &c.config, &g, rovibe_core::util::now());
    match publish_live(&c.paths, &c.config, &g, &key) {
        Ok((version, p)) => {
            let mut d = journal_detail(
                version,
                &p,
                backup.as_ref().ok().map(|b| b.path.as_ref()),
                cloud.as_ref(),
                &busy,
            );
            d["from"] = serde_json::json!("discord");
            let _ = rovibe_core::journal::log(&c.db, "user", Some(g.id), "place.published", &d);
            Ok(serde_json::json!({ "name": g.name, "version": version }))
        }
        Err(e) => {
            let _ = rovibe_core::journal::log(
                &c.db,
                "user",
                Some(g.id),
                "place.publish_failed",
                &serde_json::json!({ "error": format!("{e:#}"), "from": "discord" }),
            );
            Err(e)
        }
    }
}

/// One line on what will be sent.
fn describe(p: &Prepared) -> String {
    let age = std::fs::metadata(&p.world)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| crate::app::ago(d.as_secs() as i64))
        .unwrap_or_default();
    match &p.code {
        Some(code) => tr!(
            "{world} (world saved {age}) + code {v2} · {scripts} scripts · {v4} MB{v5}",
            world = p.world.display(),
            age,
            v2 = code.parent().unwrap_or(code).display(),
            scripts = p.scripts,
            v4 = format!("{:.1}", p.size_bytes as f64 / 1048576.0),
            v5 = if p.reused {
                tr!(" · unchanged since the last upload")
            } else {
                ""
            }
        ),
        None => tr!(
            "{file} · saved {age} · {scripts} scripts · {v3} MB",
            file = p.file.display(),
            age,
            scripts = p.scripts,
            v3 = format!("{:.1}", p.size_bytes as f64 / 1048576.0)
        ),
    }
}

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    let r = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    r.set_subtitle_selectable(true);
    r
}

pub fn dialog(parent: &gtk::Widget, ctx: Shared, g: Game, toast: Rc<dyn Fn(&str)>) {
    let (paths, cfg) = {
        let c = ctx.borrow();
        (c.paths.clone(), c.config.clone())
    };
    let info = adw::PreferencesGroup::builder()
        .description(tr!("Players get this version as soon as Roblox has it: press Publish to confirm. Agents can only upload Saved versions; only you publish, here or with /publish on Discord."))
        .build();
    // Checked before anything is sent: the world must exist; its code is merged in below.
    let file = places::place_file(&cfg, &g, None);
    info.add(&row(
        tr!("Place"),
        &g.place_id
            .map(|p| p.to_string())
            .unwrap_or_else(|| tr!("no place id: set it in the game first").into()),
    ));
    let file_row = row(
        tr!("File"),
        &match &file {
            Ok((f, _)) => tr!("{f} · adding the game's code…", f = f.display()),
            Err(e) => format!("{e:#}"),
        },
    );
    info.add(&file_row);
    if studio_open(&ctx.borrow(), &g) {
        let w = row(
            tr!("Studio has this world open"),
            tr!(
                "Unsaved changes in Studio are not in the file: save in Studio (or release the studio lock) first."
            ),
        );
        w.add_css_class("warning");
        info.add(&w);
    }

    // Others at work on the game: the upload takes their unfinished code and world.
    let busy = rovibe_core::drift::busy(&ctx.borrow().db, g.id, None, None).unwrap_or_default();
    let busy_ok = gtk::CheckButton::with_label(tr!("Publish anyway"));
    if !busy.is_empty() {
        let w = row(
            &tr!("At work on this game: {v1}", v1 = busy.join(", ")),
            tr!(
                "Publishing sends the whole world and code folder, their unfinished work included."
            ),
        );
        w.add_css_class("warning");
        busy_ok.set_valign(gtk::Align::Center);
        w.add_suffix(&busy_ok);
        info.add(&w);
    }
    // Work saved only in the place on Roblox, that publishing the world would erase (filled below).
    let cloud_row = row(
        tr!("Place on Roblox"),
        tr!("checking for work the world does not have…"),
    );
    info.add(&cloud_row);
    let cloud_ok = gtk::CheckButton::with_label(tr!("Erase it"));
    cloud_ok.set_valign(gtk::Align::Center);
    cloud_ok.set_visible(false);
    cloud_row.add_suffix(&cloud_ok);
    let lost_label = gtk::Label::new(None);
    lost_label.set_wrap(true);
    lost_label.set_xalign(0.0);
    lost_label.set_selectable(true);
    lost_label.add_css_class("caption");
    lost_label.set_visible(false);

    let key = rovibe_core::secrets::get(&paths, KEY)
        .ok()
        .flatten()
        .map(|(k, _)| k);
    if key.is_none() {
        let w = row(
            tr!("No key yet"),
            tr!(
                "Publishing uses the key for saved versions: menu › API keys… › Saved versions (universe-places \
             system, write, for this experience, created from your own account)."
            ),
        );
        w.add_css_class("warning");
        let open = gtk::Button::with_label(tr!("API keys…"));
        open.set_valign(gtk::Align::Center);
        open.set_action_name(Some("app.api-keys"));
        w.add_suffix(&open);
        info.add(&w);
    }

    let err = gtk::Label::new(None);
    err.add_css_class("error");
    err.set_wrap(true);
    err.set_visible(false);
    let spinner = gtk::Spinner::new();

    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.append(&info);
    body.append(&lost_label);
    body.append(&err);
    body.append(&spinner);

    let d = adw::Dialog::builder()
        .title(tr!("Publish « {name} » to players", name = g.name))
        .content_width(560)
        .build();
    let header = adw::HeaderBar::new();
    let ok = gtk::Button::with_label(tr!("Publish"));
    ok.add_css_class("destructive-action");
    ok.set_sensitive(false);
    header.pack_end(&ok);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(
        &adw::Clamp::builder()
            .child(&body)
            .margin_top(12)
            .margin_bottom(18)
            .margin_start(12)
            .margin_end(12)
            .build(),
    ));
    d.set_child(Some(&view));

    let ready = file.is_ok() && g.place_id.is_some() && key.is_some();
    ok.set_sensitive(false);
    // What the check found (None until it ran, or when it is off).
    let check: Rc<std::cell::RefCell<Option<CheckState>>> = Rc::default();
    let update = {
        let (ok, check, cloud_ok, busy_ok) =
            (ok.clone(), check.clone(), cloud_ok.clone(), busy_ok.clone());
        let has_busy = !busy.is_empty();
        Rc::new(move || {
            let st = check.borrow();
            let allowed = match &*st {
                None => false,
                Some(CheckState { cloud, .. }) => {
                    !cloud.as_ref().is_some_and(|c| c.blocked) || cloud_ok.is_active()
                }
            };
            ok.set_sensitive(ready && allowed && (!has_busy || busy_ok.is_active()));
        })
    };
    {
        let u = update.clone();
        cloud_ok.connect_toggled(move |_| u());
        let u = update.clone();
        busy_ok.connect_toggled(move |_| u());
    }
    if file.is_ok() {
        // Merging the code can take a second or two (rojo build), the cloud check longer: off the main thread.
        let (paths, cfg, g, file_row, err) = (
            paths.clone(),
            cfg.clone(),
            g.clone(),
            file_row.clone(),
            err.clone(),
        );
        let (cloud_row, cloud_ok, lost_label, check, update) = (
            cloud_row.clone(),
            cloud_ok.clone(),
            lost_label.clone(),
            check.clone(),
            update.clone(),
        );
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || check_and_merge(&paths, &cfg, &g))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the build thread stopped")));
            match r {
                Ok(st) => {
                    file_row.set_subtitle(&describe(&st.prepared));
                    let extra = brought_in(&st);
                    let hint = st.cloud.as_ref().and_then(|c| c.key_hint());
                    match (&st.cloud, &st.cloud_error) {
                        (Some(c), _) if c.blocked => {
                            cloud_row.set_title(tr!(
                                "The place on Roblox has work the world does not have"
                            ));
                            cloud_row.set_subtitle(&tr!("{summary} Publishing erases it: redo it in the world first, or tick « Erase it ».", summary = c.summary));
                            cloud_row.add_css_class("error");
                            cloud_ok.set_visible(true);
                            let mut lines: Vec<String> = c
                                .lost
                                .iter()
                                .flatten()
                                .take(30)
                                .map(|l| format!("• {}", rovibe_core::drift::describe(l)))
                                .collect();
                            lines.extend(notes(c).iter().map(|n| format!("({n})")));
                            lines.extend(extra);
                            lines.extend(hint.clone());
                            if !lines.is_empty() {
                                lost_label.set_text(&lines.join("\n"));
                                lost_label.set_visible(true);
                            }
                        }
                        (Some(c), _) => {
                            let mut sub = c.summary.clone();
                            for n in notes(c) {
                                sub.push_str(&format!(" ({n})"));
                            }
                            cloud_row.set_subtitle(&sub);
                            if !extra.is_empty() {
                                lost_label.set_text(&extra.join("\n"));
                                lost_label.set_visible(true);
                            }
                        }
                        (None, Some(e)) => {
                            cloud_row.set_subtitle(&tr!("not checked: {e}", e));
                            cloud_row.add_css_class("warning");
                        }
                        (None, None) => {
                            cloud_row.set_subtitle(tr!("not checked ([sync] check = false)"))
                        }
                    }
                    *check.borrow_mut() = Some(st);
                    update();
                }
                Err(e) => {
                    file_row.set_subtitle(tr!("cannot be sent (below)"));
                    file_row.add_css_class("error");
                    cloud_row.set_subtitle(tr!("not checked"));
                    err.set_text(&format!("{e:#}"));
                    err.set_visible(true);
                }
            }
        });
    }
    let Some(key) = key else {
        d.present(Some(parent));
        return;
    };

    let dd = d.clone();
    ok.connect_clicked(move |b| {
        let key = key.clone();
        let (check2, busy) = (check.clone(), busy.clone());
        err.set_visible(false);
        b.set_sensitive(false);
        spinner.start();
        // A copy of the world as it is published.
        let backup = {
            let c = ctx.borrow();
            rovibe_core::worlds::backup(&c.db, &c.config, &g, rovibe_core::util::now())
        };
        let (paths, cfg, g2) = (paths.clone(), cfg.clone(), g.clone());
        let (ctx, g, toast, dd, b, err, spinner) = (
            ctx.clone(),
            g.clone(),
            toast.clone(),
            dd.clone(),
            b.clone(),
            err.clone(),
            spinner.clone(),
        );
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || publish_live(&paths, &cfg, &g2, &key))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the upload thread stopped")));
            spinner.stop();
            let c = ctx.borrow();
            match r {
                Ok((version, p)) => {
                    let st = check2.borrow();
                    let detail = journal_detail(
                        version,
                        &p,
                        backup.as_ref().ok().map(|b| b.path.as_ref()),
                        st.as_ref().and_then(|s| s.cloud.as_ref()),
                        &busy,
                    );
                    let _ = rovibe_core::journal::log(
                        &c.db,
                        "user",
                        Some(g.id),
                        "place.published",
                        &detail,
                    );
                    toast(&tr!(
                        "« {name} » published: version {version}",
                        name = g.name,
                        version
                    ));
                    dd.close();
                }
                Err(e) => {
                    let _ = rovibe_core::journal::log(
                        &c.db,
                        "user",
                        Some(g.id),
                        "place.publish_failed",
                        &serde_json::json!({ "error": format!("{e:#}") }),
                    );
                    err.set_text(&format!("{e:#}"));
                    err.set_visible(true);
                    b.set_sensitive(true);
                }
            }
        });
    });
    d.present(Some(parent));
}

/// The selected game, for the window's Publish action.
pub fn game(ctx: &Shared, slug: &str) -> Option<Game> {
    games::get(&ctx.borrow().db, slug).ok()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// Answers like Roblox's place publishing endpoint and returns what it received.
    fn fake(
        code: u16,
        answer: &'static str,
    ) -> (String, std::sync::mpsc::Receiver<(String, String, Vec<u8>)>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let (mut len, mut key) = (0, String::new());
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap();
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => len = v.trim().parse().unwrap(),
                    "x-api-key" => key = v.trim().to_string(),
                    _ => {}
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            tx.send((first.trim().to_string(), key, body)).unwrap();
            let _ = write!(
                s,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        });
        (base, rx)
    }

    #[test]
    fn a_check_is_published_once() {
        let c = super::Checks::default();
        let shown = |at| super::Shown {
            game: "boat".into(),
            at,
            file: super::stamp(std::path::Path::new("/nowhere")),
        };
        let id = c.put(shown(std::time::Instant::now()));
        assert!(c.take("other").is_none());
        assert_eq!(c.take(&id).unwrap().game, "boat");
        assert!(c.take(&id).is_none(), "twice");
        if let Some(old) = std::time::Instant::now().checked_sub(super::BUTTON_FOR) {
            let id = c.put(shown(old));
            assert!(c.take(&id).is_none(), "too late");
        }
        let a = super::answer_bot(&c, &serde_json::json!({ "do": "publish", "check": "5-1" }));
        assert!(a["error"].as_str().unwrap().contains("/publish"), "{a}");
        // The file that was checked, changed since.
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("w.rbxl");
        std::fs::write(&f, "one").unwrap();
        let before = super::stamp(&f);
        assert_eq!(before, super::stamp(&f));
        std::fs::write(&f, "three").unwrap();
        assert_ne!(before, super::stamp(&f));
    }

    #[test]
    fn publishes_with_the_save_key() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("w.rbxlx");
        std::fs::write(&f, "<roblox/>\n").unwrap();
        let (base, rx) = fake(200, r#"{"versionNumber":42}"#);
        assert_eq!(super::send_published(&base, 5, 7, &f, "k1").unwrap(), 42);
        let (line, key, body) = rx.recv().unwrap();
        assert_eq!(
            line,
            "POST /universes/v1/5/places/7/versions?versionType=Published HTTP/1.1"
        );
        assert_eq!(key, "k1");
        assert_eq!(body, b"<roblox/>");

        let (base, _rx) = fake(403, r#"{"message":"Forbidden"}"#);
        let e = super::send_published(&base, 5, 7, &f, "k1")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("refused the key (403)") && e.contains("universe-places"),
            "{e}"
        );
    }
}
