//! `rovibe cloud`: Open Cloud actions with the optional `agent-cloud` key (see `rovibe_core::cloud`).

use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use rovibe_core::cloud::{self, Api, EventInput, Preview};
use rovibe_core::{Ctx, drift, games, journal};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum CloudCmd {
    /// Is there work in the place on Roblox that the world file does not have (and an upload would
    /// erase)? Versions saved outside RoVibe, what they hold, Studio sessions opened on the cloud place.
    Check {
        #[arg(long)]
        game: String,
    },
    /// Bring the work found only in the place on Roblox into the world file and code folder (three-way
    /// merge with RoVibe's last upload; the world is backed up first). Close the world in Studio first.
    Merge {
        #[arg(long)]
        game: String,
    },
    /// Accept the place on Roblox as it is: its newest version (or --version) stops blocking uploads,
    /// and what only it holds will be erased by the next one. Only you can do this.
    Accept {
        #[arg(long)]
        game: String,
        #[arg(long)]
        version: Option<i64>,
    },
    /// Run Luau on the game's place in a headless server in the cloud; prints its output and results.
    Luau {
        #[arg(long)]
        game: String,
        /// A .luau file to run.
        #[arg(long, conflicts_with = "script")]
        file: Option<PathBuf>,
        /// Or the code itself.
        #[arg(long)]
        script: Option<String>,
        /// Place version to run on (default: the place as Roblox has it).
        #[arg(long)]
        place_version: Option<i64>,
        /// Seconds (1 to 300).
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },
    /// The game's events on Roblox.
    #[command(subcommand)]
    Events(EventsCmd),
    /// The thumbnails of the game's page.
    #[command(subcommand)]
    Thumbnails(ThumbsCmd),
    /// Set the game's icon from a square image file or an image asset id.
    Icon {
        #[arg(long)]
        game: String,
        #[arg(long, conflicts_with = "asset")]
        file: Option<PathBuf>,
        #[arg(long)]
        asset: Option<String>,
    },
}

#[derive(Args)]
pub struct EventFields {
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    subtitle: Option<String>,
    #[arg(long)]
    description: Option<String>,
    /// RFC 3339, e.g. 2026-12-24T18:00:00Z.
    #[arg(long)]
    start: Option<String>,
    #[arg(long)]
    end: Option<String>,
    /// private or public.
    #[arg(long)]
    visibility: Option<String>,
    /// Comma-separated, e.g. newSeason,festival.
    #[arg(long, value_delimiter = ',')]
    categories: Option<Vec<String>>,
    #[arg(long)]
    tagline: Option<String>,
    #[arg(long)]
    place: Option<i64>,
}

impl EventFields {
    fn input(self) -> EventInput {
        EventInput {
            title: self.title,
            subtitle: self.subtitle,
            description: self.description,
            start_time: self.start,
            end_time: self.end,
            visibility: self.visibility,
            categories: self.categories,
            tagline: self.tagline,
            place_id: self.place,
        }
    }
}

#[derive(Subcommand)]
pub enum EventsCmd {
    List {
        #[arg(long)]
        game: String,
        /// Also events that have ended.
        #[arg(long)]
        all: bool,
    },
    /// Create an event (private unless --visibility public).
    Create {
        #[arg(long)]
        game: String,
        #[command(flatten)]
        fields: EventFields,
    },
    /// Change the given fields of an event.
    Edit {
        #[arg(long)]
        game: String,
        id: String,
        #[command(flatten)]
        fields: EventFields,
    },
    Delete {
        #[arg(long)]
        game: String,
        id: String,
    },
}

#[derive(Subcommand)]
pub enum ThumbsCmd {
    List {
        #[arg(long)]
        game: String,
    },
    /// Upload an image and add it to the thumbnails.
    Add {
        #[arg(long)]
        game: String,
        file: PathBuf,
        #[arg(long)]
        alt: Option<String>,
        /// 0 = first; default: last.
        #[arg(long)]
        position: Option<usize>,
    },
    /// Keep only these images, in this order.
    Set {
        #[arg(long)]
        game: String,
        assets: Vec<String>,
    },
}

fn check(ctx: &Ctx, g: &games::Game, json_out: bool) -> anyhow::Result<()> {
    // Compared with what an upload would send now.
    let p = rovibe_core::place_build::prepare(&ctx.paths, &ctx.config, g, None)?;
    let mut cfg = ctx.config.clone();
    cfg.sync.check = true;
    let c = drift::run(&ctx.paths, &cfg, g, &p.file)?.context("no check")?;
    if json_out {
        return print_json(&serde_json::to_value(&c)?);
    }
    println!(
        "{}: {}",
        if c.blocked { "BLOCKED" } else { "ok" },
        c.summary
    );
    for f in &c.foreign {
        println!(
            "  v{} saved {}{}",
            f.number,
            f.created.as_deref().unwrap_or("(time unknown)"),
            f.creator
                .map(|u| format!(" by Roblox user {u}"))
                .unwrap_or_default()
        );
    }
    for s in &c.cloud_sessions {
        println!(
            "  Studio on the cloud place {}{}",
            crate::fmt_time(s.opened_at),
            s.holder
                .as_deref()
                .map(|h| format!(" ({h})"))
                .unwrap_or_default()
        );
    }
    for l in c.lost.iter().flatten() {
        println!("  only in the cloud: {}", drift::describe(l));
    }
    for n in &c.notes {
        println!("  ({n})");
    }
    Ok(())
}

fn merge(ctx: &Ctx, g: &games::Game, json_out: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        !rovibe_core::cloud_merge::world_open_in_studio(&ctx.db, g.id),
        "Studio has the world of « {} » open: its next save would undo the merge. Release the studio lock \
         (or close the world) first",
        g.name
    );
    anyhow::ensure!(
        rovibe_core::secrets::get(&ctx.paths, &ctx.config.sync.key)?.is_some(),
        "no `{}` key: merging reads the place's versions (asset: read) and downloads them (legacy-asset: manage)",
        ctx.config.sync.key
    );
    let p = rovibe_core::cloud_merge::pull(&ctx.paths, &ctx.config, &ctx.db, g)?;
    if json_out {
        return print_json(&serde_json::to_value(&p)?);
    }
    let Some(p) = p else {
        println!(
            "« {} »: nothing to bring in, the place on Roblox has no version RoVibe did not make",
            g.name
        );
        return Ok(());
    };
    println!(
        "« {} »: v{} (since RoVibe's v{}) → {}",
        g.name, p.cloud_version, p.base_version, p.summary
    );
    for (path, n) in &p.merged.added {
        println!(
            "  added {path} ({n} instance{})",
            if *n > 1 { "s" } else { "" }
        );
    }
    for (path, props) in &p.merged.changed {
        println!("  changed {path}: {}", props.join(", "));
    }
    for (path, file) in &p.merged.scripts_to_code {
        println!("  script {path} → {}", file.display());
    }
    for c in &p.merged.conflicts {
        println!("  kept the world's: {c}");
    }
    for l in &p.remaining {
        println!("  still only in the cloud: {}", drift::describe(l));
    }
    if let Some(b) = &p.backup {
        println!("  world before: {}", b.display());
    }
    Ok(())
}

fn accept(ctx: &Ctx, g: &games::Game, version: Option<i64>, json_out: bool) -> anyhow::Result<()> {
    let actor = crate::assets_cmd::actor();
    anyhow::ensure!(
        !actor.starts_with("agent:"),
        "only the user can accept the cloud place as it is: tell them (agent_status)"
    );
    let version = match version {
        Some(v) => v,
        None => {
            let place = g.place_id.context("the game has no place id")?;
            let (key, _) = rovibe_core::secrets::get(&ctx.paths, &ctx.config.sync.key)?
                .with_context(|| {
                    format!(
                        "no `{}` key to read the newest version: give --version",
                        ctx.config.sync.key
                    )
                })?;
            drift::list_versions(&key, place)?
                .iter()
                .map(|v| v.number)
                .max()
                .context("Roblox lists no version: give --version")?
        }
    };
    journal::log(
        &ctx.db,
        &actor,
        Some(g.id),
        drift::ACCEPT_ACTION,
        &json!({ "version": version }),
    )?;
    if json_out {
        return print_json(&json!({ "game": g.slug, "accepted": version }));
    }
    println!(
        "« {} »: the place on Roblox as of v{version} is accepted; what only it holds will be erased by the next upload",
        g.name
    );
    Ok(())
}

fn game_of(cmd: &CloudCmd) -> &str {
    match cmd {
        CloudCmd::Luau { game, .. }
        | CloudCmd::Icon { game, .. }
        | CloudCmd::Check { game }
        | CloudCmd::Merge { game }
        | CloudCmd::Accept { game, .. } => game,
        CloudCmd::Events(
            EventsCmd::List { game, .. }
            | EventsCmd::Create { game, .. }
            | EventsCmd::Edit { game, .. }
            | EventsCmd::Delete { game, .. },
        ) => game,
        CloudCmd::Thumbnails(
            ThumbsCmd::List { game } | ThumbsCmd::Add { game, .. } | ThumbsCmd::Set { game, .. },
        ) => game,
    }
}

pub fn cloud_cmd(cmd: CloudCmd, json_out: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    let g = games::get(&ctx.db, game_of(&cmd))?;
    match cmd {
        CloudCmd::Check { .. } => return check(&ctx, &g, json_out),
        CloudCmd::Merge { .. } => return merge(&ctx, &g, json_out),
        CloudCmd::Accept { version, .. } => return accept(&ctx, &g, version, json_out),
        _ => {}
    }
    let api = Api::new(cloud::key(&ctx.paths)?);
    let (universe, place) = cloud::ids(&g)?;
    let log = |action: &str, detail: serde_json::Value| {
        journal::log(
            &ctx.db,
            &crate::assets_cmd::actor(),
            Some(g.id),
            action,
            &detail,
        )
    };
    let show = |v: &serde_json::Value| -> anyhow::Result<()> {
        if json_out {
            print_json(v)
        } else {
            println!("{}", serde_json::to_string_pretty(v)?);
            Ok(())
        }
    };
    match cmd {
        CloudCmd::Check { .. } | CloudCmd::Merge { .. } | CloudCmd::Accept { .. } => {
            unreachable!()
        }
        CloudCmd::Luau {
            file,
            script,
            place_version,
            timeout,
            ..
        } => {
            let script = match (file, script) {
                (Some(f), _) => std::fs::read_to_string(&f)
                    .with_context(|| format!("cannot read {}", f.display()))?,
                (None, Some(s)) => s,
                (None, None) => anyhow::bail!("give --file or --script"),
            };
            let r = cloud::luau_run(&api, universe, place, place_version, &script, timeout)?;
            log(
                "cloud.luau",
                json!({ "state": r.state, "task": r.task, "error": r.error }),
            )?;
            if json_out {
                return print_json(&r);
            }
            for l in &r.logs {
                println!("{l}");
            }
            println!("-- {} · results: {}", r.state, r.results);
            if let Some(e) = &r.error {
                anyhow::bail!("{e}");
            }
            Ok(())
        }
        CloudCmd::Events(EventsCmd::List { all, .. }) => {
            show(&json!(cloud::events_list(&api, universe, all)?))
        }
        CloudCmd::Events(EventsCmd::Create { fields, .. }) => {
            let group = cloud::owner(universe)?.group();
            let v = cloud::event_create(&api, universe, &fields.input(), group)?;
            log("cloud.event_created", json!({ "event": v }))?;
            show(&v)
        }
        CloudCmd::Events(EventsCmd::Edit { id, fields, .. }) => {
            let v = cloud::event_update(&api, &id, &fields.input())?;
            log("cloud.event_updated", json!({ "id": id, "event": v }))?;
            show(&v)
        }
        CloudCmd::Events(EventsCmd::Delete { id, .. }) => {
            cloud::event_delete(&api, &id)?;
            log("cloud.event_deleted", json!({ "id": id }))?;
            show(&json!({ "deleted": id }))
        }
        CloudCmd::Thumbnails(ThumbsCmd::List { .. }) => {
            show(&json!(cloud::previews_get(&api, place)?))
        }
        CloudCmd::Thumbnails(ThumbsCmd::Add {
            file,
            alt,
            position,
            ..
        }) => {
            let l = cloud::thumbnail_add(&api, universe, place, &file, alt, position)?;
            log(
                "cloud.thumbnail_added",
                json!({ "file": file, "thumbnails": l }),
            )?;
            show(&json!(l))
        }
        CloudCmd::Thumbnails(ThumbsCmd::Set { assets, .. }) => {
            let current = cloud::previews_get(&api, place)?;
            let mut list = vec![];
            for a in assets {
                let asset = cloud::asset_path(&a)?;
                list.push(
                    current
                        .iter()
                        .find(|c| c.asset == asset)
                        .cloned()
                        .unwrap_or(Preview {
                            asset,
                            alt_text: None,
                        }),
                );
            }
            cloud::previews_set(&api, place, &list)?;
            log("cloud.thumbnails_set", json!({ "thumbnails": list }))?;
            show(&json!(list))
        }
        CloudCmd::Icon { file, asset, .. } => {
            let path = match (file, asset) {
                (Some(f), _) => format!(
                    "assets/{}",
                    cloud::image_upload(&api, &f, "icon", cloud::owner(universe)?)?
                ),
                (None, Some(a)) => cloud::asset_path(&a)?,
                (None, None) => anyhow::bail!("give --file or --asset"),
            };
            cloud::icon_set(&api, place, &path)?;
            log("cloud.icon_set", json!({ "icon": path }))?;
            show(&json!({ "icon": path }))
        }
    }
}
