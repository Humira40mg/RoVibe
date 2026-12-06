//! `rovibe cloud`: Open Cloud actions with the optional `agent-cloud` key (see `rovibe_core::cloud`).

use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use rovibe_core::cloud::{self, Api, EventInput, Preview};
use rovibe_core::{Ctx, games, journal};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum CloudCmd {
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

fn game_of(cmd: &CloudCmd) -> &str {
    match cmd {
        CloudCmd::Luau { game, .. } | CloudCmd::Icon { game, .. } => game,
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
